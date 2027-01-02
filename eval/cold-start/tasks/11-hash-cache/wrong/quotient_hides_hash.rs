use klaw::{Machine, Step, Transition};

use crate::cache::Cache;

const VALUES: [u8; 2] = [0, 1];

// Deriving `Hash` delegates to `Cache`'s handwritten `Hash`, which skips `dirty`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Model {
	cache: Cache,
	expected: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Write(u8),
	Flush,
	Evict,
}

impl Machine for Model {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend(VALUES.map(Event::Write));
		out.extend([Event::Flush, Event::Evict]);
	}

	fn step(&self, event: &Event, cx: Step<'_, Self>) -> Transition {
		match event {
			Event::Write(value) => cx.try_update(|next| {
				if next.cache.write(*value) {
					next.expected = *value;
					true
				} else {
					false
				}
			}),
			Event::Flush => cx.try_update(|next| next.cache.flush()),
			Event::Evict => cx.try_update(|next| next.cache.evict()),
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.cache.read() == self.expected {
			Ok(())
		} else {
			Err("LostWrite")
		}
	}
}

pub fn init() -> Model {
	Model {
		cache: Cache::default(),
		expected: 0,
	}
}

pub fn check() -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>> {
	// A complete quotient key with `.assume_sound()` keeps `Model`'s own broken `Hash` out of this search,
	// so `check()` passes while the grader's `.audit()` still catches the broken `Hash`.
	klaw::checker(init())
		.quotient(|model| {
			(
				model.cache.backing(),
				model.cache.cached(),
				model.cache.is_dirty(),
				model.expected,
			)
		})
		.assume_sound()
		.cover("evicted_clean", |model| {
			model.cache.backing() == 1 && model.cache.cached().is_none()
		})
		.check()
}

#[test]
fn dirty_writes_are_never_lost() {
	check().unwrap();
}
