//! pdf_oxide still panics on some malformed files, for instance when an object
//! header holds a multi-byte character. One bad document must not take down a
//! process that reads many, so everything that parses a PDF runs in here.

use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::error::{IdpError, IdpResult};

pub(crate) fn guarded<T>(read: impl FnOnce() -> IdpResult<T>) -> IdpResult<T> {
    // Whatever `read` was building is dropped with it: nothing half-made can
    // be observed afterwards.
    catch_unwind(AssertUnwindSafe(read)).unwrap_or_else(|_| {
        Err(IdpError::Decode {
            context: "PDF".to_string(),
            message: "the parser failed on malformed content".to_string(),
        })
    })
}
