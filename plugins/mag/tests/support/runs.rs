//! What tests do with runs beyond starting and answering them.

use serde_json::{json, Value};

use crate::program::{Event, Mag};

impl Mag {
    pub(crate) fn start(&self, run: &str, program: &Value) {
        self.execute("test", run, program, json!({})).unwrap();
    }

    /// Sends a request to compile, and gives its answer.
    pub(crate) fn compile(&self, mut request: Value) -> Event {
        request["id"] = json!("compile");
        self.send("test", &request);
        let mut events = std::iter::from_fn(|| Some(self.next()));
        let answer = events.find(|event| event.get("in_reply_to") == Some(&json!("compile")));
        answer.unwrap()
    }

    /// Changes the graph of a run.
    pub(crate) fn apply(&self, run: &str, delta: &Value) -> Result<(), String> {
        let request = json!({"kind": "mag.apply", "id": "apply", "run_id": run, "artifact": delta});
        self.accepted("test", &request)
    }

    /// Hands a node the reply it waits for. Whether it did.
    pub(crate) fn deferred_reply(&self, reply: &Value) -> bool {
        let mut reply = reply.clone();
        reply["kind"] = json!("mag.deferred_reply");
        let heard = self.tell("test", &reply);
        let mut refusals = heard.iter();
        let taken = !refusals.any(|event| event["kind"] == "mag.deferred_reply_received");
        self.said.borrow_mut().extend(heard);
        taken
    }

    pub(crate) fn has_ended(&self, run: &str) -> bool {
        self.results.borrow().contains_key(run)
    }

    /// The result of a run that has completed.
    pub(crate) fn result(&self, run: &str) -> Value {
        self.ended(run, "completed", "result")
    }

    /// Why a run has failed.
    pub(crate) fn failure(&self, run: &str) -> String {
        let error = self.ended(run, "failed", "error");
        error.as_str().unwrap().to_owned()
    }

    fn ended(&self, run: &str, status: &str, field: &str) -> Value {
        let results = self.results.borrow();
        let result = results.get(run).unwrap_or_else(|| panic!("{run} goes on"));
        assert_eq!(result["status"], status, "{result:?}");
        result[field].clone()
    }
}
