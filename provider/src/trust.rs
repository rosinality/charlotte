//! Who may be on the other end of the socket.
//!
//! Both sides check the peer on every connection, from the kernel's audit
//! token for the connected process (not its pid, which can be reused): the
//! peer must be signed by the same team as this process, with the expected
//! bundle identifier. The team comes from this process's own signature, so
//! nothing on disk (the manifest included) can widen it.
//!
//! Debug builds may also use [`Trust::same_user_for_development`], which
//! checks only the user id. It does not exist in release builds, so no
//! environment variable or file can switch the signature check off.

use std::ffi::{c_char, c_void, CStr};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trust(Kind);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    SameTeam {
        identifier: String,
    },
    #[cfg(debug_assertions)]
    SameUser,
}

impl Trust {
    /// The peer must be signed by this process's team with this identifier
    /// ("com.rosinality.charlotte" on a provider; the app's bundle id on
    /// Charlotte).
    pub fn same_team(identifier: &str) -> Trust {
        Trust(Kind::SameTeam { identifier: identifier.into() })
    }

    /// Any process of this user (debug builds only: unsigned `cargo run`
    /// binaries and tests).
    #[cfg(debug_assertions)]
    pub fn same_user_for_development() -> Trust {
        Trust(Kind::SameUser)
    }

    /// Check the process connected on `stream`.
    pub fn check(&self, stream: &UnixStream) -> Result<(), String> {
        let fd = stream.as_raw_fd();
        let (mut uid, mut gid) = (0u32, 0u32);
        if unsafe { getpeereid(fd, &mut uid, &mut gid) } != 0 {
            return Err(format!("getpeereid: {}", std::io::Error::last_os_error()));
        }
        if uid != unsafe { geteuid() } {
            return Err("peer is another user".into());
        }
        match &self.0 {
            #[cfg(debug_assertions)]
            Kind::SameUser => Ok(()),
            Kind::SameTeam { identifier } => {
                let team = own_team().ok_or("this process isn't signed with a team identity")?;
                if !valid_identifier(identifier) || !valid_identifier(&team) {
                    return Err("bad identifier".into());
                }
                let requirement = format!(
                    "identifier \"{identifier}\" and anchor apple generic and certificate leaf[subject.OU] = \"{team}\""
                );
                check_peer(fd, &requirement)
            }
        }
    }
}

/// Identifiers and team ids go into a requirement string: no quotes.
fn valid_identifier(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
}

// --- FFI (Security, CoreFoundation, libc) ---

type CFTypeRef = *const c_void;
type OSStatus = i32;

#[repr(C)]
struct CFDictionaryKeyCallBacks([usize; 6]);
#[repr(C)]
struct CFDictionaryValueCallBacks([usize; 5]);

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;
    fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, len: isize) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        n: isize,
        kcb: *const CFDictionaryKeyCallBacks,
        vcb: *const CFDictionaryValueCallBacks,
    ) -> CFTypeRef;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFStringCreateWithBytes(alloc: CFTypeRef, bytes: *const u8, len: isize, encoding: u32, ext: u8) -> CFTypeRef;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, len: isize, encoding: u32) -> u8;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecGuestAttributeAudit: CFTypeRef;
    static kSecCodeInfoTeamIdentifier: CFTypeRef;
    fn SecCodeCopyGuestWithAttributes(host: CFTypeRef, attrs: CFTypeRef, flags: u32, guest: *mut CFTypeRef)
        -> OSStatus;
    fn SecCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> OSStatus;
    fn SecRequirementCreateWithString(text: CFTypeRef, flags: u32, requirement: *mut CFTypeRef) -> OSStatus;
    fn SecCodeCopySelf(flags: u32, code: *mut CFTypeRef) -> OSStatus;
    fn SecCodeCopyStaticCode(code: CFTypeRef, flags: u32, out: *mut CFTypeRef) -> OSStatus;
    fn SecCodeCopySigningInformation(code: CFTypeRef, flags: u32, info: *mut CFTypeRef) -> OSStatus;
}

extern "C" {
    fn getpeereid(fd: i32, uid: *mut u32, gid: *mut u32) -> i32;
    fn geteuid() -> u32;
    fn getsockopt(fd: i32, level: i32, name: i32, value: *mut c_void, len: *mut u32) -> i32;
}

const UTF8: u32 = 0x0800_0100;
const SOL_LOCAL: i32 = 0;
const LOCAL_PEERTOKEN: i32 = 0x006;
const SIGNING_INFORMATION: u32 = 1 << 1;
const ERR_REQUIREMENT_FAILED: OSStatus = -67050;

/// Releases a CF object when dropped.
struct Cf(CFTypeRef);
impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

fn cf_string(s: &str) -> Cf {
    Cf(unsafe { CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as isize, UTF8, 0) })
}

fn check_peer(fd: i32, requirement: &str) -> Result<(), String> {
    let mut token = [0u32; 8];
    let mut len = std::mem::size_of_val(&token) as u32;
    if unsafe { getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, token.as_mut_ptr().cast(), &mut len) } != 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(57) {
            // ENOTCONN: the peer hung up first, which is what a peer does
            // when it doesn't trust this process.
            return Err("the peer closed the connection (does it trust this app's signature?)".into());
        }
        return Err(format!("LOCAL_PEERTOKEN: {e}"));
    }
    unsafe {
        let data = Cf(CFDataCreate(std::ptr::null(), token.as_ptr().cast(), len as isize));
        let keys = [kSecGuestAttributeAudit];
        let values = [data.0];
        let attrs = Cf(CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        ));
        let mut code = std::ptr::null();
        let status = SecCodeCopyGuestWithAttributes(std::ptr::null(), attrs.0, 0, &mut code);
        let code = Cf(code);
        if status != 0 {
            return Err(format!("peer's code not found ({status})"));
        }
        let text = cf_string(requirement);
        let mut req = std::ptr::null();
        let status = SecRequirementCreateWithString(text.0, 0, &mut req);
        let req = Cf(req);
        if status != 0 {
            return Err(format!("bad requirement ({status})"));
        }
        match SecCodeCheckValidity(code.0, 0, req.0) {
            0 => Ok(()),
            ERR_REQUIREMENT_FAILED => Err("peer isn't signed by the expected app".into()),
            status => Err(format!("peer's signature isn't valid ({status})")),
        }
    }
}

/// This process's team identifier, if it is signed with a team identity.
pub fn own_team() -> Option<String> {
    use std::sync::OnceLock;
    static TEAM: OnceLock<Option<String>> = OnceLock::new();
    TEAM.get_or_init(|| unsafe {
        let mut me = std::ptr::null();
        if SecCodeCopySelf(0, &mut me) != 0 {
            return None;
        }
        let me = Cf(me);
        let mut stat = std::ptr::null();
        if SecCodeCopyStaticCode(me.0, 0, &mut stat) != 0 {
            return None;
        }
        let stat = Cf(stat);
        let mut info = std::ptr::null();
        if SecCodeCopySigningInformation(stat.0, SIGNING_INFORMATION, &mut info) != 0 {
            return None;
        }
        let info = Cf(info);
        let team = CFDictionaryGetValue(info.0, kSecCodeInfoTeamIdentifier);
        if team.is_null() || CFGetTypeID(team) != CFStringGetTypeID() {
            return None;
        }
        let mut buf = [0 as c_char; 64];
        if CFStringGetCString(team, buf.as_mut_ptr(), buf.len() as isize, UTF8) == 0 {
            return None;
        }
        Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
    })
    .clone()
}
