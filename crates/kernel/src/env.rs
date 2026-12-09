//! Runner-agnostic startup environment passed when creating a `Process`.

use crate::Object;

/// Initial capabilities, arguments, and environment variables for a new `Process`.
#[derive(Default)]
pub struct ProcessEnv {
    pub(crate) capabilities: Vec<(String, Object)>,
    pub(crate) args: Vec<String>,
    pub(crate) env_vars: Vec<(String, String)>,
}

impl ProcessEnv {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn capability(mut self, name: impl Into<String>, object: impl Into<Object>) -> Self {
        self.capabilities.push((name.into(), object.into()));
        self
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn env_var(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env_vars.push((key.into(), val.into()));
        self
    }
}
