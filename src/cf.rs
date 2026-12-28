use std::ffi::{CStr, c_char, c_void};

pub type Ref = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFStringGetCString(text: Ref, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
    fn CFNumberGetValue(number: Ref, kind: isize, value: *mut c_void) -> u8;
    fn CFNumberCreate(allocator: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFDictionaryCreate(a: Ref, keys: *const Ref, values: *const Ref, n: isize, on_keys: *const c_void, on_values: *const c_void) -> Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(it: Ref);
    fn CFGetTypeID(it: Ref) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
}

const UTF8: u32 = 0x0800_0100;
const SINT64: isize = 4;

pub struct Owned(Ref);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

impl Owned {
    pub fn new(it: Ref) -> Option<Owned> {
        (!it.is_null()).then(|| Owned(it))
    }

    pub fn text(s: &CStr) -> Owned {
        Owned(unsafe { CFStringCreateWithCString(std::ptr::null(), s.as_ptr(), UTF8) })
    }

    pub fn numbers(pairs: &[(&CStr, i64)]) -> Owned {
        let keys: Vec<Owned> = pairs.iter().map(|(k, _)| Owned::text(k)).collect();
        let values: Vec<Owned> =
            pairs.iter().map(|(_, v)| Owned(unsafe { CFNumberCreate(std::ptr::null(), SINT64, (&raw const *v).cast()) })).collect();
        let refs = |all: &[Owned]| all.iter().map(Owned::get).collect::<Vec<Ref>>();
        let (k, v, n) = (refs(&keys), refs(&values), pairs.len() as isize);
        let (on_keys, on_values) = (&raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks);
        Owned(unsafe { CFDictionaryCreate(std::ptr::null(), k.as_ptr(), v.as_ptr(), n, on_keys, on_values) })
    }

    pub fn get(&self) -> Ref {
        self.0
    }
}

fn is(it: Ref, kind: unsafe extern "C" fn() -> usize) -> bool {
    !it.is_null() && unsafe { CFGetTypeID(it) == kind() }
}

pub fn number(it: Ref) -> Option<u64> {
    let mut v = 0i64;
    (is(it, CFNumberGetTypeID) && unsafe { CFNumberGetValue(it, SINT64, (&raw mut v).cast()) } != 0).then_some(v.max(0) as u64)
}

pub fn string(it: Ref) -> Option<String> {
    let mut buffer = [0 as c_char; 256];
    let ok = is(it, CFStringGetTypeID) && unsafe { CFStringGetCString(it, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) } != 0;
    ok.then(|| unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned())
}

pub fn field(dictionary: Ref, key: &CStr) -> Option<Ref> {
    is(dictionary, CFDictionaryGetTypeID).then(|| unsafe { CFDictionaryGetValue(dictionary, Owned::text(key).0) })
}

pub fn list(array: Ref) -> impl Iterator<Item = Ref> {
    let n = if is(array, CFArrayGetTypeID) { unsafe { CFArrayGetCount(array) } } else { 0 };
    (0..n).map(move |i| unsafe { CFArrayGetValueAtIndex(array, i) })
}
