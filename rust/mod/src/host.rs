// SPDX-License-Identifier: GPL-2.0-or-later
//! The runtime this is loaded into (Diablo III Recomp 1.10.1): its message structures (runtime/ipc.h, kernel.h), the
//! functions it exports, and its table of Switch services.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_READWRITE};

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

struct Runtime {
    service_new: unsafe extern "C" fn(*const c_char, Handler, *mut c_void) -> *mut Service,
    service_lookup: unsafe extern "C" fn(*const c_char) -> *mut Service,
    event_pair: unsafe extern "C" fn(*mut u32, *mut u32) -> *mut KEvent,
    unwind: *const u8,
    sm: Handler,
}
unsafe impl Send for Runtime {}
unsafe impl Sync for Runtime {}

#[repr(C)]
struct KEvent {
    kind: c_int,
    refs: c_int,
    signaled: bool,
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> &'static Runtime {
    RUNTIME.get().expect("set before any service runs")
}

/// The game is being stopped: waits must end.
pub fn stopping() -> bool {
    unsafe { runtime().unwind.read_volatile() != 0 }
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

// sm:, where the game asks for services by name: ours first, then the runtime's.
unsafe extern "C" fn sm(s: *mut Service, req: *mut Req, resp: *mut Resp) {
    if (*req).cmd == 1 {
        let name = (*req).data().get(..8).map(|b| b.split(|c| *c == 0).next().unwrap_or(b)).unwrap_or(&[]);
        if let Some(found) = crate::find(name) {
            log!("service {}", String::from_utf8_lossy(name));
            return (*resp).object(found);
        }
    }
    (runtime().sm)(s, req, resp)
}

#[repr(C)]
struct ServiceDef {
    name: *const c_char,
    handler: Handler,
}

/// Puts this mod's sm: into the runtime's service table. Changes nothing when the runtime isn't one it knows.
pub unsafe fn install() -> Result<(), &'static str> {
    let exe = GetModuleHandleW(std::ptr::null());
    let export = |name: &CStr| GetProcAddress(exe, name.as_ptr() as *const u8).map(|f| f as *const c_void).ok_or("a function is missing");
    let (service_new, service_lookup) = (export(c"service_new")?, export(c"service_lookup")?);
    let (event_pair, unwind) = (export(c"kernel_create_event_pair")?, export(c"g_rt_unwind")?);

    let (table, size) = section(exe as *const u8, b".svc").ok_or("no service table")?;
    let defs = std::slice::from_raw_parts_mut(table as *mut ServiceDef, size / size_of::<ServiceDef>());
    let base = exe as usize;
    let def = defs
        .iter_mut()
        .find(|d| (d.name as usize) > base && (d.name as usize) < base + (1 << 28) && CStr::from_ptr(d.name) == c"sm:")
        .ok_or("sm: is not in the service table")?;
    let _ = RUNTIME.set(Runtime {
        service_new: std::mem::transmute::<*const c_void, unsafe extern "C" fn(*const c_char, Handler, *mut c_void) -> *mut Service>(service_new),
        service_lookup: std::mem::transmute::<*const c_void, unsafe extern "C" fn(*const c_char) -> *mut Service>(service_lookup),
        event_pair: std::mem::transmute::<*const c_void, unsafe extern "C" fn(*mut u32, *mut u32) -> *mut KEvent>(event_pair),
        unwind: unwind as *const u8,
        sm: def.handler,
    });
    let mut old = 0;
    let at = def as *mut ServiceDef as *const c_void;
    if VirtualProtect(at, size_of::<ServiceDef>(), PAGE_READWRITE, &mut old) == 0 {
        return Err("the service table cannot be written");
    }
    def.handler = sm;
    VirtualProtect(at, size_of::<ServiceDef>(), old, &mut old);
    Ok(())
}

/// Where a section of a loaded program is, and its size.
unsafe fn section(base: *const u8, name: &[u8]) -> Option<(*const u8, usize)> {
    let u32_at = |at: usize| (base.add(at) as *const u32).read_unaligned();
    let u16_at = |at: usize| (base.add(at) as *const u16).read_unaligned();
    let pe = u32_at(0x3c) as usize;
    let first = pe + 24 + u16_at(pe + 20) as usize;
    (0..u16_at(pe + 6) as usize).map(|i| first + i * 40).find_map(|h| {
        let n = std::slice::from_raw_parts(base.add(h), 8);
        (n.split(|c| *c == 0).next() == Some(name)).then(|| (base.add(u32_at(h + 12) as usize), u32_at(h + 8) as usize))
    })
}
