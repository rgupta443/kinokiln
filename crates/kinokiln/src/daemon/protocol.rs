//! NDJSON protocol between the daemon and a Python engine worker.
//!
//! Daemon -> worker on the worker's stdin; worker -> daemon on the worker's stdout (the
//! worker moves anything else that prints to stdout onto stderr before loading libraries).
//! Large data never crosses the pipe: the worker writes files and sends paths.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkerInput {
    pub path: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToWorker {
    Run {
        job_id: String,
        task: String,
        params: Value,
        inputs: Vec<WorkerInput>,
        out_dir: String,
    },
    Cancel {
        job_id: String,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkerOutput {
    pub path: String,
    #[serde(default)]
    pub meta: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromWorker {
    Ready {
        load_s: f64,
        #[serde(default)]
        memory_gb: Option<f64>,
    },
    Progress {
        /// None while the model is loading.
        #[serde(default)]
        job_id: Option<String>,
        step: f64,
        total: f64,
        #[serde(default)]
        stage: Option<String>,
    },
    Result {
        job_id: String,
        outputs: Vec<WorkerOutput>,
        run_s: f64,
        #[serde(default)]
        peak_memory_gb: Option<f64>,
    },
    Error {
        #[serde(default)]
        job_id: Option<String>,
        message: String,
        #[serde(default)]
        cancelled: bool,
    },
    Log {
        #[serde(default)]
        level: Option<String>,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_format_is_stable() {
        let run = ToWorker::Run {
            job_id: "j_1".into(),
            task: "t2i".into(),
            params: json!({"prompt": "p"}),
            inputs: vec![],
            out_dir: "/tmp/j_1".into(),
        };
        let v = serde_json::to_value(&run).unwrap();
        assert_eq!(v["type"], "run");
        assert_eq!(
            serde_json::to_string(&ToWorker::Shutdown).unwrap(),
            r#"{"type":"shutdown"}"#
        );

        let msg: FromWorker =
            serde_json::from_str(r#"{"type":"progress","job_id":"j_1","step":3,"total":8}"#)
                .unwrap();
        assert!(matches!(msg, FromWorker::Progress { step, .. } if step == 3.0));
        let msg: FromWorker = serde_json::from_str(r#"{"type":"error","message":"boom"}"#).unwrap();
        assert!(matches!(
            msg,
            FromWorker::Error {
                cancelled: false,
                job_id: None,
                ..
            }
        ));
    }
}
