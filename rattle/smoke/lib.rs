mod generated;

pub use generated::api::{Snapshot, checksum, snapshot, sum};
use generated::{mir, rt, simd};

#[cfg(test)]
mod test;
