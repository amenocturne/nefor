//! Drive one owned config child and report the detached broker's observations.

use std::sync::{atomic::Ordering, Arc, Mutex};

use nefor_protocol::{
    private_executor::{Drain, ExecutorWait, Persistence, Settlement, Status},
    PluginName,
};

use super::{
    broker::{BrokerStopReason, ConfigBootRunError},
    transport::ExitOutcome,
    Broker, BrokerShared,
};

#[derive(Debug)]
pub struct RunReport {
    /// A shutdown selected by the broker, not a child wait or a completion claim.
    pub requested_status: Option<i32>,
    pub stop: Result<BrokerStopReason, ConfigBootRunError>,
}

impl RunReport {
    /// Preserve the independent observations when forwarding across the
    /// private broker-to-wrapper boundary. A boot error may still have a wait.
    pub fn status(&self) -> Status {
        let (host_finished, wait, drain, settlement, persistence) = match &self.stop {
            Ok(BrokerStopReason::ExecutorEnded(end)) => (
                end.host_finished,
                end.outcome.as_ref(),
                if end.forced {
                    Drain::Forced
                } else if end.local_spawn_unproven || {
                    #[cfg(feature = "private-broker")]
                    {
                        end.classifier_wait_unconfirmed
                    }
                    #[cfg(not(feature = "private-broker"))]
                    {
                        false
                    }
                } {
                    Drain::Unknown
                } else {
                    Drain::Completed
                },
                end.settlement,
                end.persistence,
            ),
            Err(ConfigBootRunError::Boot(error)) => (
                false,
                error.outcome.as_ref(),
                Drain::Unknown,
                Settlement::Unknown,
                Persistence::Unknown,
            ),
            _ => (
                false,
                None,
                Drain::Unknown,
                Settlement::Unknown,
                Persistence::Unknown,
            ),
        };
        let wait = match wait {
            Some(ExitOutcome::CleanExit) => ExecutorWait::Exit(0),
            Some(ExitOutcome::ExitCode(code)) => ExecutorWait::Exit(*code),
            Some(ExitOutcome::Signal(signal)) => ExecutorWait::Signal(*signal),
            _ => ExecutorWait::Unknown,
        };
        Status {
            selected_status: self.requested_status,
            host_finished,
            wait,
            drain,
            settlement,
            persistence,
        }
    }
}

/// Start exactly one owned config child. The caller supplies its complete
/// command (including argv) and must drive this future through reaping.
/// No process status is synthesized from the shutdown request.
pub async fn run(
    shared: Arc<Mutex<BrokerShared>>,
    name: PluginName,
    command: Vec<String>,
) -> RunReport {
    run_with_diagnostics(shared, name, command).await.0
}

pub async fn run_with_diagnostics(
    shared: Arc<Mutex<BrokerShared>>,
    name: PluginName,
    command: Vec<String>,
) -> (RunReport, Vec<(String, &'static str)>) {
    let broker = Broker::new_detached(shared);
    // The config names the classifier command in each request.
    #[cfg(feature = "private-broker")]
    let broker = broker.with_classifier();
    let (code, selected) = broker.requested_exit_code_handle();
    let interrupt = broker.interrupt_handle();
    let abnormal_exits = broker.abnormal_exits_handle();
    let signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
    let running = broker.run_with_config_boot_inheriting_output(name, command, vec![]);
    tokio::pin!(running);
    let stop = if let Ok(mut signal) = signal {
        tokio::select! {
            stop = &mut running => stop,
            _ = signal.recv() => {
                interrupt.interrupt().await;
                running.await
            }
        }
    } else {
        running.await
    };
    let exits = std::mem::take(&mut *abnormal_exits.lock().unwrap_or_else(|p| p.into_inner()));
    (
        RunReport {
            requested_status: selected
                .load(Ordering::SeqCst)
                .then(|| code.load(Ordering::SeqCst)),
            stop,
        },
        exits,
    )
}
