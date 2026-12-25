//! What a config finds in `nefor.*`. Each test is an `init.lua` that runs with
//! a real engine, and most of the checks are its own.

mod files;
mod messages;
mod mistakes;
mod nefor_pm;
mod order;
mod programs;
mod values;

use std::{path::PathBuf, time::Duration};

use nefor_lua_executor::{paths::DataDir, ConfigError, RunError};
use tokio::{net::UnixStream, sync::oneshot};

/// `init.lua` finds its own folder in `dir`. `finish()` ends the test well; so
/// does nothing else. An error in a callback ends it badly.
const PRELUDE: &str = r#"
local dir = NEFOR_CONFIG_DIR
local function finish() nefor.engine.exit(0) end
nefor.bus.on_event("actor.handler_failed", function(row)
  local file <close> = assert(io.open(dir .. "/failed", "w"))
  file:write(nefor.json.decode(row.payload).body.message)
  file:close()
  nefor.engine.exit(1)
end)
"#;

struct Ended {
    dir: tempfile::TempDir,
    /// The engine's exit code.
    code: i32,
    /// How the executor ended.
    executor: Result<(), RunError>,
}

impl Ended {
    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(file)).unwrap()
    }
}

/// Run this `init.lua` without the prelude.
fn run_plain(init: &str, argv: &[&str]) -> Ended {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("init.lua"), init).unwrap();
    let init: PathBuf = dir.path().join("init.lua");
    let data_dir = DataDir::new(dir.path().join("data"));
    let argv = argv.iter().map(|arg| (*arg).to_owned()).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (code, executor) = runtime.block_on(async {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (ended, end) = oneshot::channel();
        let executor = tokio::spawn(async move {
            let result = nefor_lua_executor::run(theirs, init, argv, data_dir).await;
            let _ = ended.send(if result.is_ok() { 0 } else { 2 });
            result
        });
        let engine = nefor::serve(ours, async { end.await.unwrap() });
        let code = tokio::time::timeout(Duration::from_secs(20), engine)
            .await
            .expect("the config did not exit");
        (code, executor.await.unwrap())
    });
    Ended {
        dir,
        code,
        executor,
    }
}

/// Run this `init.lua` until it calls `finish()`.
fn run(init: &str) -> Ended {
    let ended = run_plain(&format!("{PRELUDE}{init}"), &[]);
    if ended.code == 1 {
        panic!("{}", ended.read("failed"));
    }
    ended.executor.as_ref().unwrap();
    assert_eq!(ended.code, 0);
    ended
}
