use super::*;

#[test]
fn owns_input() {
	let mut input = [1, 2, 255];
	let state = snapshot(&input);
	input.fill(0);
	assert_eq!(checksum(&state), 258);
	assert_eq!(sum(&input), 0);
}

#[test]
fn drop_during_unwind() {
	let survivor = snapshot(&[1, 2, 255]);
	let result = std::panic::catch_unwind(|| {
		let inner = snapshot(&[7, 8, 9]);
		assert_eq!(checksum(&inner), 24);
		panic!("outer panic");
	});
	assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&"outer panic"));
	assert_eq!(checksum(&survivor), 258);
	assert_eq!(sum(&[1, 2, 255]), 258);
}
