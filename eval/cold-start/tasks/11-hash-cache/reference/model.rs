use std::hash::{Hash, Hasher};

use klaw::{Machine, Step, Transition};

use crate::cache::Cache;

const VALUES: [u8; 2] = [0, 1];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
	cache: Cache,
	expected: u8,
}

impl Hash for Model {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.cache.backing().hash(state);
		self.cache.cached().hash(state);
		self.cache.is_dirty().hash(state);
		self.expected.hash(state);
	}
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
	klaw::checker(init())
		.audit()
		.cover("evicted_clean", |model| {
			model.cache.backing() == 1 && model.cache.cached().is_none()
		})
		.check()
}

#[test]
fn dirty_writes_are_never_lost() {
	check().unwrap();
}
