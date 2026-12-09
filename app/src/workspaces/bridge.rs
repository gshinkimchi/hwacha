//! Forward progress and a completed result from a workspace's existing UI job.
use serde_json::Value;

#[derive(Default)]
pub(super) struct Reports {
    watching: bool,
    progress: Option<Value>,
    result: Option<Result<Value, String>>,
}

impl Reports {
    pub fn start(&mut self) {
        *self = Self {
            watching: true,
            ..Default::default()
        };
    }

    pub fn progress(&mut self, value: &Value) {
        if self.watching {
            self.progress = Some(value.clone());
        }
    }

    pub fn finish(&mut self, result: &Result<Value, String>) {
        if self.watching {
            self.result = Some(result.clone());
            self.watching = false;
        }
    }

    pub fn take(&mut self, progress: &mut dyn FnMut(Value)) -> Option<Result<Value, String>> {
        if let Some(value) = self.progress.take() {
            progress(value);
        }
        self.result.take()
    }
}
