/// Stack left before a recursive step switches to a fresh segment.
const RED_ZONE: usize = 256 * 1024;

/// Size of each additional stack segment.
const SEGMENT: usize = 4 * 1024 * 1024;

/// Runs one step of a recursion over the tree, growing the stack on demand so
/// that deeply nested programs do not overflow it.
pub fn grow<R>(f: impl FnOnce() -> R) -> R { stacker::maybe_grow(RED_ZONE, SEGMENT, f) }
