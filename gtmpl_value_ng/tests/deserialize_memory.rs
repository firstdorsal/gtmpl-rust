//! Reading a `Value` must not cost memory in proportion to the nesting depth times the
//! size of the document. A test binary of its own, because it counts every allocation.
#![cfg(feature = "serde")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use gtmpl_value_ng::Value;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::SeqCst) + layout.size();
        PEAK.fetch_max(live, Ordering::SeqCst);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn a_deeply_nested_document_is_read_in_one_pass() {
    let depth = 125;
    let numbers = vec!["1"; 100_000].join(",");
    let document = format!("{}{}{}", "[".repeat(depth), numbers, "]".repeat(depth));

    let before = LIVE.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    let value: Value = serde_json::from_str(&document).unwrap();
    let used = PEAK.load(Ordering::SeqCst) - before;

    assert!(matches!(value, Value::Array(_)));
    // The values themselves, with room for a growing vector. Buffering once per level
    // takes hundreds of megabytes here.
    let limit = 4 * 100_000 * std::mem::size_of::<Value>();
    assert!(used < limit, "{} bytes allocated", used);
}
