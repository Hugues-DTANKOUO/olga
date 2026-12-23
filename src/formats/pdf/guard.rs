//! pdf_oxide still panics on some malformed files, for instance when an object
//! header holds a multi-byte character, and it follows nested arrays and page
//! trees as deep as they go. One bad document must not take down a process
//! that reads many, so everything that parses a PDF runs in here.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread;

use crate::error::{IdpError, IdpResult};

/// Room for hundreds of thousands of nested levels. A stack overflow aborts
/// the process and cannot be caught. Only the pages in use take up memory.
const STACK_SIZE: usize = if cfg!(target_pointer_width = "64") {
    512 << 20
} else {
    16 << 20
};

pub(crate) fn guarded<T: Send>(read: impl FnOnce() -> IdpResult<T> + Send) -> IdpResult<T> {
    let mut read = Some(read);
    let mut result = None;
    // Whatever `read` was building when it panicked is dropped with it:
    // nothing half-made can be observed afterwards.
    let mut run = || result = read.take().map(|read| catch_unwind(AssertUnwindSafe(read)));
    let has_thread = thread::scope(|scope| {
        thread::Builder::new()
            .name("olga-pdf".to_string())
            .stack_size(STACK_SIZE)
            .spawn_scoped(scope, &mut run)
            .is_ok()
    });
    if !has_thread {
        // No threads on this platform, or none left.
        run();
    }
    match result {
        Some(Ok(result)) => result,
        _ => Err(IdpError::Decode {
            context: "PDF".to_string(),
            message: "the parser failed on malformed content".to_string(),
        }),
    }
}
