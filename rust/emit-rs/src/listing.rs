//! The order `readdirSync` lists a folder in, which depends on the runtime: Node (the CLI)
//! sorts the names by byte value (libuv's `scandir` with `strcmp`), Bun (the compiled Desktop
//! sidecar) returns them in the order the file system does, as `std::fs::read_dir` does.
//!
//! [`ListingOrder::Sorted`] is the default. The sidecar routes run their work inside
//! [`with_order`]`(`[`ListingOrder::Disk`]`, ...)`; the mode lasts for that call on that thread
//! only, so nothing else (the CLI, another thread, code after the call) sees it.

use std::cell::Cell;

/// How [`arrange`] orders a folder's listing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListingOrder {
    /// Names in byte order, as Node lists them.
    #[default]
    Sorted,
    /// The file system's order, as Bun lists them.
    Disk,
}

thread_local! {
    static ORDER: Cell<ListingOrder> = const { Cell::new(ListingOrder::Sorted) };
}

/// The order listings take on this thread right now.
pub fn order() -> ListingOrder {
    ORDER.with(Cell::get)
}

/// Runs `f` with listings in `order` on this thread, then puts the previous order back (also
/// when `f` panics).
pub fn with_order<T>(order: ListingOrder, f: impl FnOnce() -> T) -> T {
    struct Restore(ListingOrder);
    impl Drop for Restore {
        fn drop(&mut self) {
            ORDER.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(ORDER.with(|cell| cell.replace(order)));
    f()
}

/// Puts `entries`, in the order `read_dir` returned them, in the current listing order:
/// sorted by the bytes of `name` in [`ListingOrder::Sorted`], left alone in
/// [`ListingOrder::Disk`].
pub fn arrange<T>(entries: &mut [T], name: impl Fn(&T) -> &[u8]) {
    if order() == ListingOrder::Sorted {
        entries.sort_by(|a, b| name(a).cmp(name(b)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_by_default_and_disk_order_only_inside_the_call() {
        let disk = || vec!["b", "a", "c"];
        let mut names = disk();
        arrange(&mut names, |n| n.as_bytes());
        assert_eq!(names, ["a", "b", "c"]);
        let inside = with_order(ListingOrder::Disk, || {
            let mut names = disk();
            arrange(&mut names, |n| n.as_bytes());
            (order(), names)
        });
        assert_eq!(inside, (ListingOrder::Disk, vec!["b", "a", "c"]));
        assert_eq!(order(), ListingOrder::Sorted);
    }

    #[test]
    fn the_order_is_put_back_after_a_panic_and_other_threads_never_see_it() {
        let caught = std::panic::catch_unwind(|| with_order(ListingOrder::Disk, || panic!("x")));
        assert!(caught.is_err());
        assert_eq!(order(), ListingOrder::Sorted);
        with_order(ListingOrder::Disk, || {
            let other = std::thread::spawn(order).join().unwrap();
            assert_eq!(other, ListingOrder::Sorted);
            assert_eq!(order(), ListingOrder::Disk);
        });
    }

    #[test]
    fn byte_order_not_char_order() {
        let mut names = vec!["é", "z", "Z", "a"];
        arrange(&mut names, |n| n.as_bytes());
        assert_eq!(names, ["Z", "a", "z", "é"]);
    }
}
