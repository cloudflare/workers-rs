//! Statics that `#[pre_init]` builds before the first event.

use std::cell::UnsafeCell;
use std::fmt;
use std::mem::MaybeUninit;
use std::ops::Deref;
use std::sync::atomic::{AtomicU8, Ordering};

/// How a `#[pre_init]` static builds its value. The macro implements it on a
/// type of its own for each static; it isn't meant to be implemented by hand.
#[doc(hidden)]
pub trait PreInitValue {
    type Value: Send + Sync + 'static;
    /// The static's name, for the message when it's read before it's built.
    const NAME: &'static str;
    fn init() -> Self::Value;
}

const UNBUILT: u8 = 0;
const BUILDING: u8 = 1;
const BUILT: u8 = 2;

/// A static built by `#[pre_init] static NAME: T = expr;`.
///
/// Reading it is a plain load: it has no "build it now" fallback the way
/// `LazyLock` does. That's what lets a snapshotted build drop `expr` and
/// everything only `expr` uses (a regex compiler, a config parser) from the
/// module, since nothing outside pre-init can reach it. Building it calls
/// `expr` directly, not through a closure the way `OnceLock` does: a closure
/// passed as `dyn FnMut` lands in the function table, which keeps it, and
/// `expr`, in every build whose `OnceLock` isn't inlined away (Emscripten's).
///
/// The value is built before anything else in the module runs, at build time
/// when `worker-build` takes the snapshot and at instantiation otherwise. An
/// initializer that needs another `#[pre_init]` static calls [`PreInit::init`]
/// on it instead of reading it, since the order the statics are built in isn't
/// specified.
pub struct PreInit<I: PreInitValue> {
    state: AtomicU8,
    value: UnsafeCell<MaybeUninit<I::Value>>,
}

// SAFETY: the value is written once, by the call to `init` that moved
// `state` from `UNBUILT` to `BUILDING`, and read only after `state` is
// `BUILT`, which that call stores with `Release` after the write and readers
// load with `Acquire`.
unsafe impl<I: PreInitValue> Sync for PreInit<I> {}

impl<I: PreInitValue> PreInit<I> {
    #[doc(hidden)]
    pub const fn new() -> Self {
        PreInit {
            state: AtomicU8::new(UNBUILT),
            value: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    /// Builds the value if it isn't built yet and returns it. Only pre-init
    /// code should call this: another static's initializer or a `#[pre_init]`
    /// function. Calling it on the request path brings the initializer back
    /// into the module.
    pub fn init(&self) -> &I::Value {
        match self
            .state
            .compare_exchange(UNBUILT, BUILDING, Ordering::Acquire, Ordering::Acquire)
        {
            Ok(_) => {
                let value = I::init();
                // SAFETY: this call moved `state` to `BUILDING`, so no one
                // else writes or reads the value until it stores `BUILT`.
                unsafe { (*self.value.get()).write(value) };
                self.state.store(BUILT, Ordering::Release);
            }
            Err(BUILT) => {}
            Err(_) => being_built(I::NAME),
        }
        // SAFETY: `state` is `BUILT`.
        unsafe { (*self.value.get()).assume_init_ref() }
    }

    fn get(&self) -> Option<&I::Value> {
        // SAFETY: `state` is `BUILT`.
        (self.state.load(Ordering::Acquire) == BUILT)
            .then(|| unsafe { (*self.value.get()).assume_init_ref() })
    }
}

impl<I: PreInitValue> Deref for PreInit<I> {
    type Target = I::Value;

    #[inline]
    fn deref(&self) -> &I::Value {
        match self.get() {
            Some(value) => value,
            None => not_built(I::NAME),
        }
    }
}

impl<I: PreInitValue> Drop for PreInit<I> {
    fn drop(&mut self) {
        if *self.state.get_mut() == BUILT {
            // SAFETY: `state` is `BUILT`, and nothing reads the value again.
            unsafe { self.value.get_mut().assume_init_drop() };
        }
    }
}

impl<I: PreInitValue> fmt::Debug for PreInit<I>
where
    I::Value: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PreInit").field(&self.get()).finish()
    }
}

/// An entry of the custom section the `#[pre_init]` macro lists each pre-init
/// export in: the export's name, then a NUL byte. wasm-bindgen reads the
/// section, so builds whose linker runs wasm-bindgen with arguments of its
/// own (Emscripten's) still find the exports.
#[doc(hidden)]
pub const fn section_entry<const N: usize>(export: &str) -> [u8; N] {
    let bytes = export.as_bytes();
    assert!(bytes.len() + 1 == N);
    let mut entry = [0; N];
    let mut i = 0;
    while i < bytes.len() {
        entry[i] = bytes[i];
        i += 1;
    }
    entry
}

#[cold]
#[inline(never)]
fn being_built(name: &str) -> ! {
    panic!(
        "the #[pre_init] static {name} was read while it was being built: its initializer \
         needs itself"
    )
}

#[cold]
#[inline(never)]
fn not_built(name: &str) -> ! {
    panic!(
        "the #[pre_init] static {name} was read before it was built; an initializer that \
         needs it should call {name}.init()"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static BUILDS: AtomicUsize = AtomicUsize::new(0);

    struct Base;
    impl PreInitValue for Base {
        type Value = u32;
        const NAME: &'static str = "BASE";
        fn init() -> u32 {
            BUILDS.fetch_add(1, Ordering::SeqCst);
            20
        }
    }
    static BASE: PreInit<Base> = PreInit::new();

    struct Derived;
    impl PreInitValue for Derived {
        type Value = u32;
        const NAME: &'static str = "DERIVED";
        fn init() -> u32 {
            *BASE.init() + 1
        }
    }
    static DERIVED: PreInit<Derived> = PreInit::new();

    #[test]
    fn section_entry_is_the_name_and_a_nul() {
        const ENTRY: [u8; 4] = section_entry("abc");
        assert_eq!(&ENTRY, b"abc\0");
    }

    #[test]
    fn init_builds_once_and_dependencies_first() {
        assert_eq!(*DERIVED.init(), 21);
        assert_eq!(*BASE.init(), 20);
        assert_eq!(*BASE + *DERIVED, 41);
        assert_eq!(BUILDS.load(Ordering::SeqCst), 1);
    }

    struct Unbuilt;
    impl PreInitValue for Unbuilt {
        type Value = u32;
        const NAME: &'static str = "UNBUILT";
        fn init() -> u32 {
            0
        }
    }

    struct Cyclic;
    impl PreInitValue for Cyclic {
        type Value = u32;
        const NAME: &'static str = "CYCLIC";
        fn init() -> u32 {
            *CYCLIC.init()
        }
    }
    static CYCLIC: PreInit<Cyclic> = PreInit::new();

    #[test]
    #[should_panic(expected = "the #[pre_init] static CYCLIC was read while it was being built")]
    fn an_initializer_that_needs_itself_panics() {
        CYCLIC.init();
    }

    #[test]
    #[should_panic(expected = "the #[pre_init] static UNBUILT was read before it was built")]
    fn reading_before_init_panics() {
        static UNBUILT: PreInit<Unbuilt> = PreInit::new();
        let _ = *UNBUILT;
    }
}
