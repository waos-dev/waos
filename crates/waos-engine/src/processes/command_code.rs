//! What a command's file runs: the one owner that turns the file into the component the engine
//! runs ([`CommandCode`]). A component file an app holds is compiled by the engine's compiler into
//! a code folder of its own, named by the file's content, so the same file is compiled once and
//! loaded by mapping its code from then on, as an installed app's is.
//!
//! The invariants the code folders keep (`code_folder`): a folder belongs to one component that
//! never changes, which naming it by a hash of the bytes compiled makes so, the hash one no
//! component can be made to share with another; and only the engine writes in it, so the folder is
//! WaOS's, never one an app reaches.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use wasmtime::component::Component;

use crate::code_execution::CodeError;
use crate::compiler::Compiler;

/// The code of the commands apps start. Every clone is the same.
#[derive(Clone)]
pub(crate) struct CommandCode {
    compiler: Compiler,
    /// Where each component's code folder is made, by its content.
    folders: Arc<Path>,
}

impl CommandCode {
    /// Command code compiled by `compiler` into code folders in `folders`.
    pub(crate) fn new(compiler: Compiler, folders: PathBuf) -> CommandCode {
        CommandCode {
            compiler,
            folders: Arc::from(folders),
        }
    }

    /// The component `bytes` are, compiled into its code folder unless it is already; a
    /// failure for bytes that are no component this engine runs. Blocks for seconds where it
    /// compiles, so call it off the program's thread.
    pub(crate) fn component_of(&self, bytes: &[u8]) -> Result<Component, CodeError> {
        let code = self.folders.join(content_name(bytes));
        if !self.compiler.is_compiled(&code) {
            self.compiler.compile_bytes(bytes, &code)?;
        }
        self.compiler.load(&code)
    }
}

/// The name of the code folder of the component `bytes` are: their SHA-256, in hexadecimal.
fn content_name(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hash.iter().fold(String::new(), |mut name, byte| {
        // Writing to a `String` does not fail.
        let _ = write!(name, "{byte:02x}");
        name
    })
}
