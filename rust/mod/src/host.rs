// SPDX-License-Identifier: GPL-2.0-or-later
//! The program this is loaded into, our Diablo III Recomp: its mod interface (runtime/mod_api.h) and its message
//! structures (runtime/ipc.h, kernel.h).

use std::ffi::{c_char, c_int, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;

use crate::log;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Buf {
    addr: u64,
    size: u64,
}

#[repr(C)]
pub struct Req {
    kind: u32,
    pub cmd: u32,
    data: *const u8,
    data_size: u32,
    pid: u64,
    copy: [u32; 8],
    moved: [u32; 8],
    ncopy: c_int,
    nmoved: c_int,
    x: [Buf; 8],
    a: [Buf; 8],
    b: [Buf; 8],
    c: [Buf; 8],
    nx: c_int,
    na: c_int,
    nb: c_int,
    nc: c_int,
    // (the domain fields follow; not used here)
}

#[repr(C)]
pub struct Resp {
    pub result: u32,
    data: [u8; 0x200],
    data_size: u32,
    copy: [u32; 8],
    moved: [u32; 8],
    ncopy: c_int,
    nmoved: c_int,
    pub objects: [*mut Service; 8],
    pub nobjects: c_int,
}

type Handler = unsafe extern "C" fn(*mut Service, *mut Req, *mut Resp);

#[repr(C)]
pub struct Service {
    name: *const c_char,
    handler: Handler,
    state: *mut c_void,
    refs: c_int,
    on_close: Option<unsafe extern "C" fn(*mut Service)>,
}

impl Req {
    /// A number of the request, 0 past its end.
    pub fn u32(&self, at: usize) -> u32 {
        self.data().get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    pub fn data(&self) -> &[u8] {
        if self.data.is_null() {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.data, self.data_size as usize) }
    }
    // A buffer may come as a pair, one of them empty: the one that isn't.
    fn pick(first: (&[Buf; 8], c_int), second: (&[Buf; 8], c_int), i: usize) -> Option<Buf> {
        [first, second].into_iter().filter(|(_, n)| (i as c_int) < *n).map(|(b, _)| b[i]).find(|b| b.size != 0 && b.addr != 0)
    }
    /// What the game sends in buffer i.
    pub fn input(&self, i: usize) -> &[u8] {
        Self::pick((&self.a, self.na), (&self.x, self.nx), i)
            .map_or(&[], |b| unsafe { std::slice::from_raw_parts(b.addr as *const u8, b.size as usize) })
    }
    /// Where the game wants the answer of buffer i.
    #[allow(clippy::mut_from_ref)] // (the game's memory, not this struct's)
    pub fn output(&self, i: usize) -> &mut [u8] {
        Self::pick((&self.b, self.nb), (&self.c, self.nc), i)
            .map_or(&mut [], |b| unsafe { std::slice::from_raw_parts_mut(b.addr as *mut u8, b.size as usize) })
    }
    /// For the log: the buffers' sizes and the start of each one sent.
    pub fn shape(&self) -> String {
        let list = |b: &[Buf; 8], n: c_int| b[..n.clamp(0, 8) as usize].iter().map(|b| b.size).collect::<Vec<_>>();
        let sent: Vec<_> = (0..4).map(|i| self.input(i)).map(|b| b[..b.len().min(48)].escape_ascii().to_string()).collect();
        format!(
            "data {:02x?} a {:?} x {:?} b {:?} c {:?} sent {sent:?}",
            self.data(),
            list(&self.a, self.na),
            list(&self.x, self.nx),
            list(&self.b, self.nb),
            list(&self.c, self.nc)
        )
    }
    pub fn input_string(&self, i: usize) -> String {
        let b = self.input(i);
        String::from_utf8_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]).into_owned()
    }
}

impl Resp {
    pub fn put(&mut self, at: usize, v: &[u8]) {
        self.data[at..at + v.len()].copy_from_slice(v);
        self.data_size = self.data_size.max((at + v.len()) as u32);
    }
    pub fn u32(&mut self, at: usize, v: u32) {
        self.put(at, &v.to_le_bytes());
    }
    pub fn object(&mut self, s: *mut Service) {
        self.objects[self.nobjects as usize] = s;
        self.nobjects += 1;
    }
    /// A handle to an event that has already happened.
    pub fn happened(&mut self) {
        self.copy[self.ncopy as usize] = happened();
        self.ncopy += 1;
    }
}

/// The version of the interface this mod is made for.
const VERSION: u32 = 1;

/// ModApi
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    version: u32,
    size: u32,
    service_new: unsafe extern "C" fn(*const c_char, Handler, *mut c_void) -> *mut Service,
    service_lookup: unsafe extern "C" fn(*const c_char) -> *mut Service,
    event_pair: unsafe extern "C" fn(*mut u32, *mut u32) -> *mut KEvent,
    stopping: *const c_int,
    set_find_service: unsafe extern "C" fn(unsafe extern "C" fn(*const c_char) -> *mut Service),
}
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

#[repr(C)]
pub struct KEvent {
    kind: c_int,
    refs: c_int,
    signaled: bool,
}

static RUNTIME: OnceLock<Api> = OnceLock::new();

fn runtime() -> &'static Api {
    RUNTIME.get().expect("set before any service runs")
}

/// The game is being stopped: waits must end.
pub fn stopping() -> bool {
    RUNTIME.get().is_some_and(|r| unsafe { r.stopping.read_volatile() != 0 }) // (none: in the tests)
}

fn happened() -> u32 {
    let (mut w, mut r) = (0, 0);
    unsafe { (*(runtime().event_pair)(&mut w, &mut r)).signaled = true };
    r
}

pub type Serve = Box<dyn Fn(&Req, &mut Resp) + Send + Sync>;

unsafe extern "C" fn serve(s: *mut Service, req: *mut Req, resp: *mut Resp) {
    let f = &*((*s).state as *const Serve);
    if catch_unwind(AssertUnwindSafe(|| f(&*req, &mut *resp))).is_err() {
        log!("{}: cmd {} failed inside the mod", CStr::from_ptr((*s).name).to_string_lossy(), (*req).cmd);
        (*resp).result = 0xE401;
    }
}

unsafe extern "C" fn closed(s: *mut Service) {
    let state = std::mem::replace(&mut (*s).state, std::ptr::null_mut());
    if !state.is_null() {
        (*s).handler = gone;
        drop(Box::from_raw(state as *mut Serve));
    }
}

unsafe extern "C" fn gone(_: *mut Service, _: *mut Req, resp: *mut Resp) {
    (*resp).result = 0xE401;
}

/// A service (or an object of one) answered by f.
pub fn service(name: &CStr, f: Serve) -> *mut Service {
    unsafe {
        let s = (runtime().service_new)(name.as_ptr(), serve, Box::into_raw(Box::new(f)) as *mut c_void);
        (*s).on_close = Some(closed);
        s
    }
}

/// The runtime's own service.
pub struct Original(*mut Service);
unsafe impl Send for Original {}
unsafe impl Sync for Original {}

impl Original {
    pub fn named(name: &CStr) -> Self {
        Original(unsafe { (runtime().service_lookup)(name.as_ptr()) })
    }
    /// An object that a service of the runtime returned.
    pub fn object(s: *mut Service) -> Self {
        Original(s)
    }
    pub fn answer(&self, req: &Req, resp: &mut Resp) {
        unsafe { ((*self.0).handler)(self.0, req as *const Req as *mut Req, resp) }
    }
}

// The game asks for a service: ours first, then the runtime's.
unsafe extern "C" fn find(name: *const c_char) -> *mut Service {
    let name = CStr::from_ptr(name);
    let Some(found) = crate::find(name.to_bytes()) else { return std::ptr::null_mut() };
    log!("service {}", name.to_string_lossy());
    found
}

/// From here on this mod answers its services. Changes nothing when the program is of another version.
pub unsafe fn install(api: *const Api) -> Result<(), String> {
    let (version, size) = ((*api).version, (*api).size as usize);
    if version != VERSION || size < size_of::<Api>() {
        return Err(format!("this Diablo III Recomp has mod interface {version}, not {VERSION}: update both"));
    }
    let _ = RUNTIME.set(*api);
    (runtime().set_find_service)(find);
    Ok(())
}
