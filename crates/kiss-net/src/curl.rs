//! libcurl: the functions that kiss calls, and one transfer with the callbacks that curl needs.
//!
//! This is the only file of the crate with `unsafe` code. A [`Transfer`] never blocks: its owner
//! waits for the sockets in [`Transfer::sockets`] and for [`Transfer::timer`], and then calls
//! [`Transfer::step`] or [`Transfer::step_timer`].

use bytes::Bytes;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_void};
use std::ptr::{NonNull, null, null_mut};
use std::sync::OnceLock;
use std::time::Duration;

#[cfg(unix)]
pub(crate) type Socket = c_int;
#[cfg(windows)]
pub(crate) type Socket = std::os::windows::io::RawSocket;

/// What a socket waits for, as curl counts it.
pub(crate) const READ: c_int = 1;
pub(crate) const WRITE: c_int = 2;

type Handle = *mut c_void;

/// `struct CURLMsg`; the result is a union of a pointer and a number.
#[repr(C)]
struct Message {
    kind: c_int,
    easy: Handle,
    result: usize,
}

/// `struct curl_blob`
#[repr(C)]
struct Blob {
    data: *const c_void,
    len: usize,
    flags: c_uint,
}

macro_rules! library {
    ($($name:ident: fn($($argument:ty),* $(; $rest:tt)?) $(-> $answer:ty)?;)*) => {
        struct Library { $($name: unsafe extern "C" fn($($argument),* $(, $rest)?) $(-> $answer)?),* }

        impl Library {
            /// libcurl and the libraries it brings cost 4 ms and 4 MB, and many runs never connect.
            /// So it loads with the first connection and not with the program.
            #[cfg(target_os = "macos")]
            fn load() -> Option<Self> {
                // SAFETY: the names are C strings, and the types above are those of curl's header.
                unsafe {
                    let library = libc::dlopen(c"/usr/lib/libcurl.4.dylib".as_ptr(), libc::RTLD_LAZY);
                    if library.is_null() {
                        return None;
                    }
                    Some(Self { $($name: {
                        let found = libc::dlsym(library, concat!(stringify!($name), "\0").as_ptr().cast());
                        if found.is_null() {
                            return None;
                        }
                        std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($argument),* $(, $rest)?) $(-> $answer)?>(found)
                    }),* })
                }
            }

            #[cfg(not(target_os = "macos"))]
            fn load() -> Option<Self> {
                extern crate curl_sys as _;
                unsafe extern "C" { $(fn $name($(_: $argument),* $(, $rest)?) $(-> $answer)?;)* }
                Some(Self { $($name),* })
            }
        }
    };
}

library! {
    curl_global_init: fn(c_long) -> c_int;
    curl_global_trace: fn(*const c_char) -> c_int;
    curl_easy_init: fn() -> Handle;
    curl_easy_cleanup: fn(Handle);
    curl_easy_setopt: fn(Handle, c_int; ...) -> c_int;
    curl_easy_getinfo: fn(Handle, c_int; ...) -> c_int;
    curl_easy_pause: fn(Handle, c_int) -> c_int;
    curl_easy_recv: fn(Handle, *mut c_void, usize, *mut usize) -> c_int;
    curl_easy_send: fn(Handle, *const c_void, usize, *mut usize) -> c_int;
    curl_easy_strerror: fn(c_int) -> *const c_char;
    curl_multi_init: fn() -> Handle;
    curl_multi_cleanup: fn(Handle) -> c_int;
    curl_multi_setopt: fn(Handle, c_int; ...) -> c_int;
    curl_multi_add_handle: fn(Handle, Handle) -> c_int;
    curl_multi_remove_handle: fn(Handle, Handle) -> c_int;
    curl_multi_socket_action: fn(Handle, Socket, c_int, *mut c_int) -> c_int;
    curl_multi_timeout: fn(Handle, *mut c_long) -> c_int;
    curl_multi_info_read: fn(Handle, *mut c_int) -> *mut Message;
    curl_slist_append: fn(Handle, *const c_char) -> Handle;
    curl_slist_free_all: fn(Handle);
}

fn library() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            let library = Library::load()?;
            // SAFETY: once for the process, before any other call.
            unsafe {
                (library.curl_global_init)(3); // CURL_GLOBAL_DEFAULT
                // `on_log` needs the frames of HTTP/2.
                (library.curl_global_trace)(c"http/2".as_ptr());
            }
            Some(library)
        })
        .as_ref()
}

mod option {
    use super::c_int;
    pub const VERBOSE: c_int = 41;
    pub const NOPROGRESS: c_int = 43;
    pub const NOBODY: c_int = 44;
    pub const POST: c_int = 47;
    pub const HTTP_VERSION: c_int = 84;
    pub const NOSIGNAL: c_int = 99;
    pub const TCP_NODELAY: c_int = 121;
    pub const CONNECT_ONLY: c_int = 141;
    pub const TIMEOUT_MS: c_int = 155;
    pub const CONNECTTIMEOUT_MS: c_int = 156;
    pub const TCP_KEEPALIVE: c_int = 213;
    pub const SUPPRESS_CONNECT_HEADERS: c_int = 265;
    pub const WRITEDATA: c_int = 10_001;
    pub const URL: c_int = 10_002;
    pub const PROXY: c_int = 10_004;
    pub const READDATA: c_int = 10_009;
    pub const ERRORBUFFER: c_int = 10_010;
    pub const POSTFIELDS: c_int = 10_015;
    pub const HTTPHEADER: c_int = 10_023;
    pub const HEADERDATA: c_int = 10_029;
    pub const CUSTOMREQUEST: c_int = 10_036;
    pub const CAINFO: c_int = 10_065;
    pub const DEBUGDATA: c_int = 10_095;
    pub const CAPATH: c_int = 10_097;
    pub const NOPROXY: c_int = 10_177;
    pub const RESOLVE: c_int = 10_203;
    pub const PROXY_CAINFO: c_int = 10_246;
    pub const PROXY_CAPATH: c_int = 10_247;
    pub const PREREQDATA: c_int = 10_313;
    pub const WRITEFUNCTION: c_int = 20_011;
    pub const READFUNCTION: c_int = 20_012;
    pub const HEADERFUNCTION: c_int = 20_079;
    pub const DEBUGFUNCTION: c_int = 20_094;
    pub const PREREQFUNCTION: c_int = 20_312;
    pub const POSTFIELDSIZE_LARGE: c_int = 30_120;
    pub const CAINFO_BLOB: c_int = 40_309;
    pub const PROXY_CAINFO_BLOB: c_int = 40_310;

    pub const MULTI_MAXCONNECTS: c_int = 6;
    pub const MULTI_SOCKETDATA: c_int = 10_002;
    pub const MULTI_TIMERDATA: c_int = 10_005;
    pub const MULTI_SOCKETFUNCTION: c_int = 20_001;
    pub const MULTI_TIMERFUNCTION: c_int = 20_004;

    pub const INFO_RESPONSE_CODE: c_int = 0x0020_0002;
    pub const INFO_OS_ERRNO: c_int = 0x0020_0019;
    pub const INFO_HTTP_VERSION: c_int = 0x0020_002e;
    pub const INFO_ACTIVESOCKET: c_int = 0x0050_002c;
}

const POLL_REMOVE: c_int = 4;
const AGAIN: c_int = 81;
const READ_PAUSE: usize = 0x1000_0001;
/// The number that asks curl to look at its timers.
#[cfg(unix)]
const NO_SOCKET: Socket = -1;
#[cfg(windows)]
const NO_SOCKET: Socket = !0;

/// A socket that curl waits for. `birth` tells two sockets with the same number apart.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Interest {
    pub socket: Socket,
    pub birth: u32,
    pub wants: c_int,
}

/// The certificates to trust in place of the system's.
pub(crate) enum Roots {
    File(CString),
    Pem(Vec<u8>),
}

pub(crate) struct Start<'a> {
    pub url: &'a CStr,
    pub method: &'a CStr,
    pub headers: &'a [CString],
    /// Empty for a direct connection.
    pub proxy: &'a CStr,
    pub roots: Option<&'static Roots>,
    /// `HOST:PORT:ADDRESS[,ADDRESS]`: connect to these addresses and ask no name server.
    pub pin: Option<&'a CStr>,
    pub body: Option<Bytes>,
    /// More of the body follows with [`Transfer::upload`].
    pub streams_body: bool,
    pub http1: bool,
    /// Fail before any byte of the request goes out when the server does not agree on HTTP/2.
    pub http2_only: bool,
    /// Open the connection, TLS included, and leave the rest to the caller.
    pub connect_only: bool,
    pub connect_timeout: Option<Duration>,
    pub timeout: Option<Duration>,
}

/// What the callbacks fill. It lives in its own allocation, because curl keeps its address. The
/// code reaches it only through that address and holds no reference while curl runs.
struct Shared {
    head: Vec<u8>,
    body: Vec<u8>,
    upload: Vec<u8>,
    upload_from: usize,
    upload_open: bool,
    upload_paused: bool,
    sockets: Vec<Interest>,
    births: u32,
    timer: c_long,
    http2: bool,
    /// The server ended its stream.
    ended: bool,
    error: [c_char; 256],
}

/// A curl handle with its live connection. It serves one request after the other.
pub(crate) struct Transfer {
    curl: &'static Library,
    multi: Handle,
    easy: Handle,
    headers: Handle,
    pins: Handle,
    shared: NonNull<Shared>,
    /// curl reads the body of the request from here.
    request: Option<Bytes>,
    result: Option<c_int>,
}

// SAFETY: curl allows any thread to use a handle, only not two at once, and `Transfer` has no
// method that takes `&self` and calls curl in a way that changes the handle.
unsafe impl Send for Transfer {}
// SAFETY: the methods with `&self` read memory that only methods with `&mut self` change.
unsafe impl Sync for Transfer {}

impl Transfer {
    /// `None` when the system has no usable libcurl.
    pub fn new() -> Option<Self> {
        let curl = library()?;
        let shared = NonNull::from(Box::leak(Box::new(Shared {
            head: Vec::new(),
            body: Vec::new(),
            upload: Vec::new(),
            upload_from: 0,
            upload_open: false,
            upload_paused: false,
            sockets: Vec::new(),
            births: 0,
            timer: -1,
            http2: false,
            ended: false,
            error: [0; 256],
        })));
        // SAFETY: the callbacks have the types that curl documents, and `shared` outlives `multi`.
        let multi = unsafe {
            let multi = (curl.curl_multi_init)();
            let set = curl.curl_multi_setopt;
            set(
                multi,
                option::MULTI_SOCKETFUNCTION,
                on_socket as *const c_void,
            );
            set(multi, option::MULTI_SOCKETDATA, shared.as_ptr());
            set(
                multi,
                option::MULTI_TIMERFUNCTION,
                on_timer as *const c_void,
            );
            set(multi, option::MULTI_TIMERDATA, shared.as_ptr());
            set(multi, option::MULTI_MAXCONNECTS, 1 as c_long);
            multi
        };
        Some(Self {
            curl,
            multi,
            easy: null_mut(),
            headers: null_mut(),
            pins: null_mut(),
            shared,
            request: None,
            result: None,
        })
    }

    fn shared(&self) -> &Shared {
        // SAFETY: the allocation lives as long as `self`, and curl writes to it only inside the
        // methods with `&mut self`.
        unsafe { self.shared.as_ref() }
    }

    fn shared_mut(&mut self) -> &mut Shared {
        // SAFETY: as in `shared`, and `&mut self` makes this the only reference.
        unsafe { self.shared.as_mut() }
    }

    /// Sends a request on the connection of the last one when it is still open. Answers false
    /// when curl refuses the URL, the method or a header.
    pub fn start(&mut self, start: Start<'_>) -> bool {
        self.end();
        let shared = self.shared_mut();
        shared.ended = false;
        shared.error[0] = 0;
        let shared = self.shared.as_ptr();
        let curl = self.curl;
        let ms = |limit: Option<Duration>| -> c_long {
            limit.map_or(0, |limit| {
                limit.as_millis().try_into().unwrap_or(c_long::MAX)
            })
        };
        // SAFETY: curl copies every string; the list, the pins and the body stay in `self` until
        // `end`; `roots` is static; the callbacks have the types that curl documents.
        unsafe {
            let easy = (curl.curl_easy_init)();
            if easy.is_null() {
                return false;
            }
            self.easy = easy;
            for header in start.headers {
                self.headers = (curl.curl_slist_append)(self.headers, header.as_ptr());
            }
            let set = curl.curl_easy_setopt;
            if let Some(pin) = start.pin {
                self.pins = (curl.curl_slist_append)(null_mut(), pin.as_ptr());
                set(easy, option::RESOLVE, self.pins);
            }
            set(easy, option::URL, start.url.as_ptr());
            for (name, value) in [
                (option::NOSIGNAL, 1),
                (option::NOPROGRESS, 1),
                (option::TCP_NODELAY, 1),
                (option::TCP_KEEPALIVE, 1),
                (option::SUPPRESS_CONNECT_HEADERS, 1),
                (option::CONNECTTIMEOUT_MS, ms(start.connect_timeout)),
                (option::TIMEOUT_MS, ms(start.timeout)),
                (option::HTTP_VERSION, if start.http1 { 2 } else { 4 }), // 1.1, or 2 over TLS
            ] {
                set(easy, name, value as c_long);
            }
            set(easy, option::ERRORBUFFER, &raw mut (*shared).error);
            set(easy, option::HTTPHEADER, self.headers);
            set(easy, option::WRITEFUNCTION, on_body as *const c_void);
            set(easy, option::WRITEDATA, shared);
            set(easy, option::HEADERFUNCTION, on_head as *const c_void);
            set(easy, option::HEADERDATA, shared);
            if start.http2_only {
                set(easy, option::VERBOSE, 1 as c_long);
                set(easy, option::DEBUGFUNCTION, on_log as *const c_void);
                set(easy, option::DEBUGDATA, shared);
                set(easy, option::PREREQFUNCTION, on_ready as *const c_void);
                set(easy, option::PREREQDATA, shared);
            }
            // Set both, so that curl never applies its own reading of the environment.
            set(easy, option::PROXY, start.proxy.as_ptr());
            set(easy, option::NOPROXY, c"".as_ptr());
            if let Some(roots) = start.roots {
                set(easy, option::CAPATH, null::<c_char>());
                set(easy, option::PROXY_CAPATH, null::<c_char>());
                match roots {
                    Roots::File(path) => {
                        set(easy, option::CAINFO, path.as_ptr());
                        set(easy, option::PROXY_CAINFO, path.as_ptr());
                    }
                    Roots::Pem(pem) => {
                        let blob = Blob {
                            data: pem.as_ptr().cast(),
                            len: pem.len(),
                            flags: 0, // curl does not copy it
                        };
                        set(easy, option::CAINFO, null::<c_char>());
                        set(easy, option::PROXY_CAINFO, null::<c_char>());
                        set(easy, option::CAINFO_BLOB, &raw const blob);
                        set(easy, option::PROXY_CAINFO_BLOB, &raw const blob);
                    }
                }
            }
            if start.connect_only {
                set(easy, option::CONNECT_ONLY, 1 as c_long);
            } else {
                self.request = start.body;
                if start.streams_body {
                    (*shared).upload_open = true;
                    set(easy, option::POST, 1 as c_long);
                    set(easy, option::READFUNCTION, on_read as *const c_void);
                    set(easy, option::READDATA, shared);
                } else if let Some(body) = &self.request {
                    set(easy, option::POST, 1 as c_long);
                    set(easy, option::POSTFIELDS, body.as_ptr());
                    set(easy, option::POSTFIELDSIZE_LARGE, body.len() as i64);
                }
                if start.method == c"HEAD" {
                    set(easy, option::NOBODY, 1 as c_long);
                } else {
                    set(easy, option::CUSTOMREQUEST, start.method.as_ptr());
                }
            }
            (curl.curl_multi_add_handle)(self.multi, easy) == 0
        }
    }

    /// Ends the request and keeps the connection when the reply was read to its end.
    pub fn end(&mut self) {
        // SAFETY: the handles are null or live, and null is allowed for the lists.
        unsafe {
            if !self.easy.is_null() {
                (self.curl.curl_multi_remove_handle)(self.multi, self.easy);
                (self.curl.curl_easy_cleanup)(self.easy);
                self.easy = null_mut();
            }
            (self.curl.curl_slist_free_all)(self.headers);
            (self.curl.curl_slist_free_all)(self.pins);
        }
        (self.headers, self.pins) = (null_mut(), null_mut());
        (self.request, self.result) = (None, None);
        let shared = self.shared_mut();
        shared.head = Vec::new();
        shared.body = Vec::new();
        shared.upload = Vec::new();
        shared.upload_from = 0;
        (shared.upload_open, shared.upload_paused) = (false, false);
    }

    pub fn sockets(&self) -> &[Interest] {
        &self.shared().sockets
    }

    /// How long curl wants to wait without news from a socket. Zero asks for a step at once.
    pub fn timer(&self) -> Option<Duration> {
        u64::try_from(self.shared().timer)
            .ok()
            .map(Duration::from_millis)
    }

    /// Lets curl handle a socket that is ready to `READ`, to `WRITE`, or both.
    pub fn step(&mut self, socket: Socket, ready: c_int) {
        let (mut running, mut left) = (0, 0);
        let mut timer: c_long = -1;
        let shared = self.shared.as_ptr();
        // SAFETY: the handles are live. No reference to `shared` exists while curl runs.
        unsafe {
            if (*shared).upload_paused {
                // curl 8.5 reads nothing more after a frame of HTTP/2 while an upload is paused.
                // `on_read` pauses it again at once when there is still nothing to send.
                (*shared).upload_paused = false;
                (self.curl.curl_easy_pause)(self.easy, 0);
            }
            (self.curl.curl_multi_socket_action)(self.multi, socket, ready, &mut running);
            // curl tells `on_timer` only about a new time. A timer that `upload` set, or one that
            // ended a moment too early, would leave curl waiting for a time that is not known here.
            (self.curl.curl_multi_timeout)(self.multi, &mut timer);
            (*shared).timer = timer;
            // curl waits for the end of our body even when the server has ended the reply.
            if (*shared).ended && (*shared).upload_open {
                self.finish_upload();
            }
            loop {
                let message = (self.curl.curl_multi_info_read)(self.multi, &mut left);
                if message.is_null() {
                    break;
                }
                if (*message).kind == 1 && (*message).easy == self.easy {
                    self.result = Some((*message).result as c_int);
                }
            }
        }
    }

    pub fn step_timer(&mut self) {
        self.step(NO_SOCKET, 0);
    }

    /// Adds bytes to a streamed body.
    pub fn upload(&mut self, bytes: &[u8]) {
        self.shared_mut().upload.extend_from_slice(bytes);
        self.resume_upload();
    }

    pub fn finish_upload(&mut self) {
        self.shared_mut().upload_open = false;
        self.resume_upload();
    }

    fn resume_upload(&mut self) {
        if std::mem::take(&mut self.shared_mut().upload_paused) {
            // SAFETY: a paused upload has a live handle.
            unsafe { (self.curl.curl_easy_pause)(self.easy, 0) };
            self.shared_mut().timer = 0;
        }
    }

    /// curl's number for how the request ended, or `None` while it runs. Zero is success.
    pub fn result(&self) -> Option<i32> {
        self.result
    }

    pub fn head(&self) -> &[u8] {
        &self.shared().head
    }

    pub fn has_body(&self) -> bool {
        !self.shared().body.is_empty()
    }

    /// The bytes of the body that have arrived since the last call.
    pub fn take_body(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.shared_mut().body)
    }

    fn number(&self, info: c_int) -> c_long {
        let mut value: c_long = 0;
        if !self.easy.is_null() {
            // SAFETY: `info` is one of the kinds that write a `long`.
            unsafe { (self.curl.curl_easy_getinfo)(self.easy, info, &raw mut value) };
        }
        value
    }

    pub fn status(&self) -> u16 {
        self.number(option::INFO_RESPONSE_CODE) as u16
    }

    /// Whether the reply came over HTTP/2. The connection stays that way for the next request.
    pub fn is_http2(&mut self) -> bool {
        let http2 = self.number(option::INFO_HTTP_VERSION) == 3;
        self.shared_mut().http2 = http2;
        http2
    }

    /// The number of the system's error behind a failed connection, or zero.
    #[allow(clippy::unnecessary_cast)] // a C `long` has 32 bits on Windows only
    pub fn os_error(&self) -> i32 {
        self.number(option::INFO_OS_ERRNO) as i32
    }

    /// curl's words for a failed request. They never hold a header or a body.
    pub fn error_text(&self) -> String {
        // SAFETY: curl ends the text in `error` with a zero, and `curl_easy_strerror` answers a
        // static text for every number.
        let text = unsafe {
            if self.shared().error[0] != 0 {
                CStr::from_ptr(self.shared().error.as_ptr())
            } else {
                CStr::from_ptr((self.curl.curl_easy_strerror)(self.result.unwrap_or(0)))
            }
        };
        text.to_string_lossy().into_owned()
    }

    /// The socket of a connection made with `connect_only`.
    pub fn active_socket(&self) -> Socket {
        let mut socket = NO_SOCKET;
        // SAFETY: this kind writes a `curl_socket_t`.
        unsafe {
            (self.curl.curl_easy_getinfo)(self.easy, option::INFO_ACTIVESOCKET, &raw mut socket);
        }
        socket
    }

    /// Reads from a connection made with `connect_only`: `None` when it would block, zero at its
    /// end.
    pub fn receive(&mut self, into: &mut [u8]) -> Option<Result<usize, String>> {
        let mut count = 0;
        // SAFETY: curl writes at most `into.len()` bytes.
        let code = unsafe {
            (self.curl.curl_easy_recv)(self.easy, into.as_mut_ptr().cast(), into.len(), &mut count)
        };
        self.raw_answer(code, count)
    }

    /// Writes to a connection made with `connect_only`: `None` when it would block.
    pub fn send(&mut self, bytes: &[u8]) -> Option<Result<usize, String>> {
        let mut count = 0;
        // SAFETY: curl reads at most `bytes.len()` bytes.
        let code = unsafe {
            (self.curl.curl_easy_send)(self.easy, bytes.as_ptr().cast(), bytes.len(), &mut count)
        };
        self.raw_answer(code, count)
    }

    fn raw_answer(&self, code: c_int, count: usize) -> Option<Result<usize, String>> {
        match code {
            0 => Some(Ok(count)),
            AGAIN => None,
            // SAFETY: curl has a static text for every number.
            _ => Some(Err(unsafe {
                CStr::from_ptr((self.curl.curl_easy_strerror)(code))
                    .to_string_lossy()
                    .into_owned()
            })),
        }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.end();
        // SAFETY: `end` freed the easy handle, and after the multi handle is gone nothing holds the
        // address of `shared`, which came from a `Box`.
        unsafe {
            (self.curl.curl_multi_cleanup)(self.multi);
            drop(Box::from_raw(self.shared.as_ptr()));
        }
    }
}

// The callbacks. `shared` is always the address that `Transfer::new` made, and curl calls them only
// inside a call by the owner of the transfer, which holds no reference to it then.

unsafe extern "C" fn on_body(
    data: *const u8,
    size: usize,
    count: usize,
    shared: *mut Shared,
) -> usize {
    // SAFETY: curl gives `size * count` readable bytes.
    unsafe {
        let bytes = std::slice::from_raw_parts(data, size * count);
        (*shared).body.extend_from_slice(bytes);
    }
    size * count
}

unsafe extern "C" fn on_head(
    data: *const u8,
    size: usize,
    count: usize,
    shared: *mut Shared,
) -> usize {
    // SAFETY: as in `on_body`.
    unsafe {
        let bytes = std::slice::from_raw_parts(data, size * count);
        let head = &mut (*shared).head;
        // A new status line starts a new head, so that the one of a proxy never shows.
        if bytes.starts_with(b"HTTP/") {
            head.clear();
        }
        head.extend_from_slice(bytes);
    }
    size * count
}

/// Feeds a streamed body, and pauses the upload while there is nothing to send.
unsafe extern "C" fn on_read(
    into: *mut u8,
    size: usize,
    count: usize,
    shared: *mut Shared,
) -> usize {
    // SAFETY: curl gives room for `size * count` bytes.
    unsafe {
        let shared = &mut *shared;
        let left = &shared.upload[shared.upload_from..];
        let taken = left.len().min(size * count);
        std::ptr::copy_nonoverlapping(left.as_ptr(), into, taken);
        shared.upload_from += taken;
        if shared.upload_from == shared.upload.len() {
            shared.upload.clear();
            shared.upload_from = 0;
        }
        if taken == 0 && shared.upload_open {
            shared.upload_paused = true;
            return READ_PAUSE;
        }
        taken
    }
}

unsafe extern "C" fn on_socket(
    _: Handle,
    socket: Socket,
    what: c_int,
    shared: *mut Shared,
    _: Handle,
) -> c_int {
    // SAFETY: see above.
    let shared = unsafe { &mut *shared };
    let known = shared
        .sockets
        .iter()
        .position(|known| known.socket == socket);
    match (known, what) {
        (Some(at), POLL_REMOVE) => {
            shared.sockets.swap_remove(at);
        }
        (None, POLL_REMOVE) => {}
        (Some(at), _) => shared.sockets[at].wants = what & 3,
        (None, _) => {
            shared.births = shared.births.wrapping_add(1);
            let birth = shared.births;
            shared.sockets.push(Interest {
                socket,
                birth,
                wants: what & 3,
            });
        }
    }
    0
}

unsafe extern "C" fn on_timer(_: Handle, ms: c_long, shared: *mut Shared) -> c_int {
    // SAFETY: see above.
    unsafe { (*shared).timer = ms };
    0
}

/// curl names the protocol that TLS agreed on, and the end of a stream, only in its log.
unsafe extern "C" fn on_log(
    _: Handle,
    kind: c_int,
    text: *const u8,
    len: usize,
    shared: *mut Shared,
) -> c_int {
    if kind == 0 {
        // SAFETY: curl gives `len` readable bytes.
        let text = unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(text, len)) };
        // SAFETY: see above.
        let shared = unsafe { &mut *shared };
        if text.contains("<- FRAME[") && text.contains("eos=1") {
            shared.ended = true;
        }
        if text.starts_with("ALPN") {
            shared.http2 = text.contains("accepted") && text.contains("h2");
        }
    }
    0
}

/// curl calls this on a ready connection, before it sends the request.
unsafe extern "C" fn on_ready(
    shared: *mut Shared,
    _: *const c_char,
    _: *const c_char,
    _: c_int,
    _: c_int,
) -> c_int {
    // SAFETY: see above.
    c_int::from(unsafe { !(*shared).http2 })
}
