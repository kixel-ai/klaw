//! A bounded queue whose writer fills a slot before readers can see it.

pub mod ring;

#[cfg(test)]
mod model;
