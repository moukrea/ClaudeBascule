//! Hears the desktop turn its accessibility off (Linux, `org.a11y.Status.IsEnabled`). From at-spi2-core 2.61 on
//! it does each time the last assistive technology leaves, whoever had turned it on: a browser started from then
//! on does not join the bus. This is a connection to the session bus that waits for the desktop's own word, and
//! costs nothing meanwhile.
//!
//! An assistive technology of our own would keep it on too, from 2.61 on. But each key a GTK 3 program gets then
//! goes through the accessibility bus: 1.3 to 1.7 ms more for each, measured with 2.60 and 2.62.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const RULE: &str = "type='signal',sender='org.a11y.Bus',path='/org/a11y/bus',\
    interface='org.freedesktop.DBus.Properties',member='PropertiesChanged'";

pub struct Ear {
    stream: UnixStream,
    moved: Arc<AtomicBool>,
    gone: Arc<AtomicBool>,
}

impl Ear {
    /// On the session bus at `address` (`DBUS_SESSION_BUS_ADDRESS`). None: it does not answer.
    pub fn listen(address: &str) -> Option<Ear> {
        let stream = connect(address)?;
        let patience = Some(Duration::from_secs(5));
        stream.set_read_timeout(patience).ok()?;
        stream.set_write_timeout(patience).ok()?;
        let mut r = BufReader::new(stream.try_clone().ok()?);
        // SAFETY: it only says who runs this.
        let me = unsafe { libc::getuid() }.to_string();
        let me: String = me.bytes().map(|b| format!("{b:02x}")).collect();
        let hello = format!("\0AUTH EXTERNAL {me}\r\n");
        (&stream).write_all(hello.as_bytes()).ok()?;
        let mut line = String::new();
        r.read_line(&mut line).ok()?;
        if !line.starts_with("OK ") {
            return None;
        }
        let mut asked = b"BEGIN\r\n".to_vec();
        asked.extend(call(1, "Hello", None));
        asked.extend(call(2, "AddMatch", Some(RULE)));
        (&stream).write_all(&asked).ok()?;
        stream.set_read_timeout(None).ok()?;
        let (moved, gone): (Arc<AtomicBool>, Arc<AtomicBool>) = Default::default();
        let (m, g) = (moved.clone(), gone.clone());
        crate::alive::spawn("accessibility switch", move || {
            while let Ok(it) = says_it(&mut r) {
                m.fetch_or(it, Ordering::SeqCst);
            }
            g.store(true, Ordering::SeqCst);
        })
        .ok()?;
        Some(Ear {
            stream,
            moved,
            gone,
        })
    }

    /// Whether the desktop said something since `heard`.
    pub fn moved(&self) -> bool {
        self.moved.load(Ordering::SeqCst)
    }

    pub fn heard(&self) -> bool {
        self.moved.swap(false, Ordering::SeqCst)
    }

    /// The bus is still there.
    pub fn there(&self) -> bool {
        !self.gone.load(Ordering::SeqCst)
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// `unix:path=/run/user/1000/bus`, `unix:abstract=/tmp/dbus-x,guid=…`; several, separated by `;`.
fn connect(address: &str) -> Option<UnixStream> {
    let one = |kv: &str| match kv.split_once('=')? {
        ("path", p) => UnixStream::connect(plain(p)).ok(),
        ("abstract", n) => {
            let at = SocketAddr::from_abstract_name(plain(n)).ok()?;
            UnixStream::connect_addr(&at).ok()
        }
        _ => None,
    };
    let all = address
        .split(';')
        .filter_map(|a| a.trim().strip_prefix("unix:"));
    all.flat_map(|a| a.split(',')).find_map(one)
}

/// A value of an address: what is not plain in it is written `%2d`.
fn plain(value: &str) -> String {
    let mut out = vec![];
    let mut b = value.bytes();
    while let Some(c) = b.next() {
        let hex: Option<u8> = (c == b'%')
            .then(|| b.next().zip(b.next()))
            .flatten()
            .and_then(|(h, l)| u8::from_str_radix(std::str::from_utf8(&[h, l]).ok()?, 16).ok());
        out.push(hex.unwrap_or(c));
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A call to the bus itself (the D-Bus specification, « Message Format »).
fn call(serial: u32, member: &str, argument: Option<&str>) -> Vec<u8> {
    let whole = |v: &mut Vec<u8>| v.resize(v.len().next_multiple_of(8), 0);
    let text = |v: &mut Vec<u8>, s: &str| {
        v.extend((s.len() as u32).to_le_bytes());
        v.extend(s.as_bytes());
        v.push(0);
    };
    let bus = "org.freedesktop.DBus";
    let mut fields = vec![];
    for (code, kind, value) in [
        (1, b'o', "/org/freedesktop/DBus"),
        (2, b's', bus),
        (3, b's', member),
        (6, b's', bus),
    ] {
        whole(&mut fields);
        fields.extend([code, 1, kind, 0]);
        text(&mut fields, value);
    }
    let mut body = vec![];
    if let Some(a) = argument {
        text(&mut body, a);
        whole(&mut fields);
        fields.extend([8, 1, b'g', 0, 1, b's', 0]);
    }
    let mut m = vec![b'l', 1, 0, 1];
    for n in [body.len() as u32, serial, fields.len() as u32] {
        m.extend(n.to_le_bytes());
    }
    m.extend(fields);
    whole(&mut m);
    m.extend(body);
    m
}

/// Read one message: whether it is the one waited for, beside the bus's own answers.
fn says_it(r: &mut impl Read) -> std::io::Result<bool> {
    let mut head = [0; 16];
    r.read_exact(&mut head)?;
    let n = |at: usize| {
        let b = [head[at], head[at + 1], head[at + 2], head[at + 3]];
        let little = head[0] == b'l';
        (if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }) as usize
    };
    let rest = n(12).next_multiple_of(8) + n(4);
    // The bus's own limit is a hundred times more; these are a few hundred bytes.
    if rest > 1 << 20 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut all = vec![0; rest];
    r.read_exact(&mut all)?;
    let name = b"PropertiesChanged";
    Ok(head[1] == 4 && all.windows(name.len()).any(|w| w == name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn until(what: impl Fn() -> bool) -> bool {
        for _ in 0..200 {
            if what() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// A session bus of the test's, which answers as dbus-daemon does.
    #[test]
    fn the_desktop_s_word_is_heard_and_the_end_of_its_bus_too() {
        let dir = std::env::temp_dir().join(format!("bascule-ear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let l = UnixListener::bind(dir.join("a bus")).unwrap();
        let (say, said) = std::sync::mpsc::channel::<bool>();
        let bus = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let uid = unsafe { libc::getuid() }.to_string();
            let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
            assert_eq!(line, format!("\0AUTH EXTERNAL {hex}\r\n"));
            (&s).write_all(b"OK 1234\r\n").unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            assert_eq!(line, "BEGIN\r\n");
            let mut asked = vec![0; call(1, "Hello", None).len()];
            r.read_exact(&mut asked).unwrap();
            assert_eq!(asked, call(1, "Hello", None));
            let mut asked = vec![0; call(2, "AddMatch", Some(RULE)).len()];
            r.read_exact(&mut asked).unwrap();
            // Its own signal comes first, then the desktop's.
            for ours in [false, true] {
                said.recv().unwrap();
                let mut m = call(
                    9,
                    if ours {
                        "PropertiesChanged"
                    } else {
                        "NameAcquired"
                    },
                    Some("x"),
                );
                m[1] = 4;
                (&s).write_all(&m).unwrap();
            }
            said.recv().unwrap();
        });
        let path = dir.join("a%20bus");
        let ear = Ear::listen(&format!("tcp:host=x;unix:guid=1,path={}", path.display())).unwrap();
        say.send(true).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        assert!(!ear.moved(), "the bus's own signal says nothing");
        say.send(true).unwrap();
        assert!(until(|| ear.moved()));
        assert!(ear.heard() && !ear.moved() && ear.there());
        say.send(true).unwrap();
        bus.join().unwrap();
        assert!(until(|| !ear.there()), "the session ended");
        assert!(Ear::listen("unix:path=/nowhere/bus").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_call_is_laid_out_as_the_specification_says() {
        let m = call(2, "AddMatch", Some("abc"));
        assert_eq!((m[0], m[1], m[3]), (b'l', 1, 1));
        let n = |at: usize| u32::from_le_bytes(m[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!((n(4), n(8)), (8, 2));
        assert_eq!(m.len(), 16 + n(12).next_multiple_of(8) + n(4));
        assert_eq!(&m[m.len() - 8..], b"\x03\0\0\0abc\0");
        assert_eq!(&m[16..24], b"\x01\x01o\0\x15\0\0\0");
    }
}
