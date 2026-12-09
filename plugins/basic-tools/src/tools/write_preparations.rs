use std::collections::{hash_map::RandomState, HashMap, VecDeque};
use std::hash::BuildHasher;
use std::io;
use std::path::Path;

use serde_json::{json, Map, Value};
use tokio::task::JoinSet;

use super::prepared_write::{PreparedWrite, WriteTargetRequest};
use super::write_file::{bad_args, parse_args};
use crate::error::ToolError;

// A reservation follows a call from prepare admission through execution, so
// the execute queue cannot fill independently of already approved calls.
// This also bounds queued execute frames to 16 times the SDK's frame cap.
const MAX_PREPARATIONS: usize = 16;
const MAX_ID_BYTES: usize = 1024;

#[cfg(test)]
type WorkHook = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

fn preparation_limit() -> usize {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: limit is writable storage for this process's descriptor limit.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return 0;
    }
    // An existing target pins two descriptors. Execution can open three
    // more; keep another 32 for runtime / stdio / process pipes and I/O.
    let soft = usize::try_from(limit.rlim_cur).unwrap_or(usize::MAX);
    MAX_PREPARATIONS.min(soft.saturating_sub(35) / 2)
}

pub(crate) struct WritePreparations {
    entries: HashMap<String, (String, PreparedWrite)>,
    instance: RandomState,
    sequence: u64,
    limit: usize,
    queue: VecDeque<(String, Work)>,
    active: Option<(String, Active)>,
    worker: JoinSet<Completion>,
    #[cfg(test)]
    pub(crate) before_work: Option<WorkHook>,
}

enum Work {
    Prepare(WriteTargetRequest),
    Execute(PreparedWrite, Value),
}

enum Active {
    Preparing,
    Discarded,
    Executing,
}

enum Completion {
    Prepared(Result<PreparedWrite, ToolError>),
    Executed(Result<Value, ToolError>),
}

impl Default for WritePreparations {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            instance: RandomState::new(),
            sequence: 0,
            limit: preparation_limit(),
            queue: VecDeque::new(),
            active: None,
            worker: JoinSet::new(),
            #[cfg(test)]
            before_work: None,
        }
    }
}

impl WritePreparations {
    pub(crate) fn prepare(&mut self, id: &str, body: &Map<String, Value>) -> Result<(), ToolError> {
        if id.len() > MAX_ID_BYTES {
            return Err(bad_args("write preparation id exceeds the byte limit"));
        }
        if self.entries.contains_key(id)
            || self.active.as_ref().is_some_and(|(key, _)| key == id)
            || self.queue.iter().any(|(key, _)| key == id)
        {
            return Err(bad_args("duplicate write preparation"));
        }
        if self.entries.len() + self.queue.len() + usize::from(self.active.is_some()) >= self.limit
        {
            return Err(bad_args("write preparation limit reached"));
        }
        let cwd = body
            .get("cwd")
            .and_then(Value::as_str)
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| bad_args("write preparation requires an absolute launch cwd"))?;
        let home = std::env::var_os("HOME").unwrap_or_default();
        let request = WriteTargetRequest::new(
            body.get("args").unwrap_or(&Value::Null),
            cwd,
            Path::new(&home),
        )?;
        self.queue.push_back((id.into(), Work::Prepare(request)));
        Ok(())
    }

    pub(crate) fn discard(&mut self, id: &str) {
        self.entries.remove(id);
        self.queue
            .retain(|(key, work)| key != id || matches!(work, Work::Execute(..)));
        if let Some((key, state @ Active::Preparing)) = &mut self.active {
            if key == id {
                *state = Active::Discarded;
            }
        }
    }

    pub(crate) fn accept(
        &mut self,
        id: &str,
        args: Option<Value>,
        handle: Option<&str>,
    ) -> Result<(), ToolError> {
        // A duplicate while the accepted invocation is outstanding must not
        // send an error that could be mistaken for that invocation's result.
        if matches!(&self.active, Some((key, Active::Executing)) if key == id)
            || self
                .queue
                .iter()
                .any(|(key, work)| key == id && matches!(work, Work::Execute(..)))
        {
            return Ok(());
        }
        let entry = self.entries.remove(id);
        self.discard(id);
        let (expected, write) = entry.ok_or_else(|| bad_args("write preparation unavailable"))?;
        if handle != Some(expected.as_str()) {
            return Err(bad_args("write preparation handle mismatch"));
        }
        let mut args = args.unwrap_or(Value::Null);
        parse_args(&args)?;
        if let Value::Object(fields) = &mut args {
            fields.retain(|name, _| matches!(name.as_str(), "path" | "old_string" | "new_string"));
        }
        self.queue
            .push_back((id.into(), Work::Execute(write, args)));
        Ok(())
    }

    pub(crate) fn start_next(&mut self) {
        if self.active.is_some() {
            return;
        }
        let Some((id, work)) = self.queue.pop_front() else {
            return;
        };
        let state = match work {
            Work::Prepare(_) => Active::Preparing,
            Work::Execute(..) => Active::Executing,
        };
        #[cfg(test)]
        let hook = self.before_work.clone().map(|hook| (hook, id.clone()));
        if matches!(&work, Work::Execute(..)) {
            tracing::debug!(target: "basic_tools::invocation", id, "prepared write worker dispatched");
        }
        self.active = Some((id, state));
        self.worker.spawn_blocking(move || {
            #[cfg(test)]
            if let Some((hook, id)) = hook {
                hook(&id);
            }
            match work {
                Work::Prepare(request) => Completion::Prepared(request.resolve()),
                Work::Execute(write, args) => {
                    Completion::Executed(write.execute_edited(&args).map(Value::String))
                }
            }
        });
    }

    /// At quit, let a write that already started finish so a file is never
    /// left half written. Queued work that has not started is dropped.
    pub(crate) async fn finish_started_write(&mut self) -> io::Result<Option<Map<String, Value>>> {
        if !matches!(self.active, Some((_, Active::Executing))) {
            return Ok(None);
        }
        self.next_reply().await
    }

    pub(crate) async fn next_reply(&mut self) -> io::Result<Option<Map<String, Value>>> {
        if self.active.is_none() {
            return std::future::pending().await;
        }
        let completion = self
            .worker
            .join_next()
            .await
            .ok_or_else(|| io::Error::other("prepared write worker missing"))?
            .map_err(io::Error::other)?;
        let (id, state) = self
            .active
            .take()
            .ok_or_else(|| io::Error::other("prepared write marker missing"))?;
        match completion {
            Completion::Prepared(_) if matches!(state, Active::Discarded) => Ok(None),
            Completion::Prepared(outcome) => {
                let result = outcome.and_then(|write| self.remember(&id, write));
                Ok(Some(reply("basic-tools.write.prepared", &id, result)))
            }
            Completion::Executed(result) => {
                Ok(Some(reply("basic-tools.write.result", &id, result)))
            }
        }
    }

    fn remember(&mut self, id: &str, write: PreparedWrite) -> Result<Value, ToolError> {
        let resolved = write
            .resolved_path()
            .to_str()
            .ok_or_else(|| bad_args("resolved path is not UTF-8"))?;
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| bad_args("preparation sequence exhausted"))?;
        let handle = format!("{:016x}-{}", self.instance.hash_one(0_u8), self.sequence);
        let reply = json!({"handle": handle, "resolved": resolved});
        self.entries.insert(id.into(), (handle, write));
        Ok(reply)
    }
}

pub(crate) fn reply(kind: &str, id: &str, result: Result<Value, ToolError>) -> Map<String, Value> {
    let mut reply = Map::from_iter([("kind".into(), kind.into()), ("id".into(), id.into())]);
    match result {
        Ok(output) => {
            reply.insert("output".into(), output);
        }
        Err(error) => {
            reply.insert("error".into(), error.to_string().into());
        }
    }
    reply
}
