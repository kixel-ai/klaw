//! Pin the future once and replace it in place with its output on completion.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

pub(super) trait Job {
	fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()>;
	fn output(&self) -> &dyn Any;
}

pub(super) fn pin<'a, F: Future + 'a>(future: F) -> Pin<Box<dyn Job + 'a>>
where
	F::Output: Any,
{
	Box::pin(Storage::Running(future))
}

enum Storage<F: Future> {
	Running(F),
	Finished(F::Output),
	Dropping,
}

impl<F: Future> Job for Storage<F>
where
	F::Output: Any,
{
	fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
		// SAFETY: Storage is private and structurally pins Running's field. It has
		// only derived auto traits and ordinary drop glue. Neither poll nor unwind
		// ever moves the field out. Pin::set drops it in place after this borrow ends.
		#[allow(unsafe_code, reason = "structural pin projection of the running future")]
		let future = unsafe {
			self.as_mut().map_unchecked_mut(|slot| match slot {
				Self::Running(future) => future,
				Self::Finished(_) | Self::Dropping => panic!("polled a completed task"),
			})
		};
		let output = std::task::ready!(future.poll(cx));
		// If dropping the future panics the output still unwinds on the stack.
		self.as_mut().set(Self::Dropping);
		self.set(Self::Finished(output));
		Poll::Ready(())
	}

	fn output(&self) -> &dyn Any {
		let Self::Finished(value) = self else {
			unreachable!("unfinished task")
		};
		value
	}
}
