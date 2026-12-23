use std::{cell::Cell, fmt};

thread_local! {
    static LONGEST: Cell<usize> = const { Cell::new(0) };
}

pub fn line(text: fmt::Arguments) {
    let length = fmt::format(text).len();
    LONGEST.set(LONGEST.get().max(length));
}

pub fn take_longest() -> usize {
    LONGEST.replace(0)
}

macro_rules! eprintln {
    ($($part:tt)*) => {
        $crate::log::line(format_args!($($part)*))
    };
}
