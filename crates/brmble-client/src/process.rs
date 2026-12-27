//! What a program with an open microphone needs from its process.

/// Ends this process at once, whatever its threads are doing. It prints nothing and runs no
/// destructors, so nothing can hold it up. The system then closes the microphone.
pub fn end_now(code: u8) -> ! {
    #[cfg(windows)]
    crate::windows::end_process(code.into());
    // Skips standard output if another thread is writing to it.
    std::process::exit(code.into())
}

/// Asks the system to make no crash report of this process, because its memory holds what the
/// microphone hears. Call it before anything is recorded. A child process inherits a part of it.
///
/// On Windows the process ends without any report after an abort, an access violation or a full
/// stack; a panic that only ends its thread never makes one. What stays possible: a dump that
/// somebody makes on purpose, one of the whole system after a blue screen, and memory that Windows
/// puts in its page file. Elsewhere this does nothing.
pub fn avoid_crash_reports() {
    #[cfg(windows)]
    crate::windows::avoid_crash_reports();
}
