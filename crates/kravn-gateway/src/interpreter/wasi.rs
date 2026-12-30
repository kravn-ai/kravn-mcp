//! Lo que Python puede pedirle al host: las funciones de WASI (preview 1) que importa, sobre el disco en memoria
//! de `fs.rs`. No hay red, ni variables de entorno del gateway, ni archivos del host.
//!
//! Lo que llega de Python es hostil: toda dirección de memoria se valida y ningún trabajo del host crece sin tope,
//! porque el corte por tiempo solo actúa cuando se vuelve a Python.

use super::fs::{Errno, Fs, Ino, Open, Res, Stat, ROOT};
use super::zlib::Stream;
use rand::rngs::OsRng;
use rand::TryRngCore;
use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wasmtime::{Caller, Linker, Memory, StoreLimits};

const WASI: &str = "wasi_snapshot_preview1";
const MAX_OPEN: usize = 256;
/// Los flujos de zlib abiertos a la vez: cada uno ocupa cientos de KB del host.
const MAX_STREAMS: usize = 64;
const ZLIB: &str = "dev/zlib/";
/// La carpeta raíz, que Python recibe ya abierta.
const ROOT_FD: u32 = 3;

const RIGHT_READ: u64 = 1 << 1;
const RIGHT_WRITE: u64 = 1 << 6;
const APPEND: u16 = 1;

/// Python pidió terminar, con este código.
#[derive(Debug)]
pub struct Exit(pub i32);

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "exit code {}", self.0)
    }
}

impl std::error::Error for Exit {}

/// Lo que se escribe en una salida: se guarda el principio y se descarta el resto.
struct Capture {
    bytes: Vec<u8>,
    max: usize,
}

impl Capture {
    fn push(&mut self, data: &[u8]) {
        let left = self.max - self.bytes.len();
        self.bytes.extend_from_slice(&data[..data.len().min(left)]);
    }
}

#[derive(Clone, Copy)]
enum Fd {
    In,
    Out,
    Err,
    /// Un flujo de `zlib.rs`, que está en `streams`.
    Zlib,
    Node {
        ino: Ino,
        at: u64,
        read: bool,
        write: bool,
        append: bool,
    },
}

/// El estado de una ejecución.
pub struct Ctx {
    pub fs: Fs,
    /// Se conoce recién cuando el módulo está armado.
    pub memory: Option<Memory>,
    pub limits: StoreLimits,
    fds: BTreeMap<u32, Fd>,
    streams: BTreeMap<u32, Stream>,
    args: Vec<String>,
    env: Vec<String>,
    out: Capture,
    err: Capture,
    started: Instant,
    deadline: Instant,
}

impl Ctx {
    pub fn new(
        fs: Fs,
        limits: StoreLimits,
        args: Vec<String>,
        env: Vec<String>,
        max_log: usize,
        deadline: Instant,
    ) -> Self {
        let log = || Capture {
            bytes: Vec::new(),
            max: max_log,
        };
        let root = Fd::Node {
            ino: ROOT,
            at: 0,
            read: true,
            write: false,
            append: false,
        };
        Self {
            fs,
            memory: None,
            limits,
            fds: BTreeMap::from([(0, Fd::In), (1, Fd::Out), (2, Fd::Err), (ROOT_FD, root)]),
            streams: BTreeMap::new(),
            args,
            env,
            out: log(),
            err: log(),
            started: Instant::now(),
            deadline,
        }
    }

    /// Lo que se escribió en stdout y en stderr.
    pub fn logs(&self) -> [&[u8]; 2] {
        [&self.out.bytes, &self.err.bytes]
    }

    fn fd(&self, fd: u32) -> Res<Fd> {
        self.fds.get(&fd).copied().ok_or(Errno::Badf)
    }

    fn ino(&self, fd: u32) -> Res<Ino> {
        match self.fd(fd)? {
            Fd::Node { ino, .. } => Ok(ino),
            _ => Err(Errno::Badf),
        }
    }

    /// El lugar donde está parado un archivo abierto.
    fn position(&mut self, fd: u32) -> Res<&mut u64> {
        match self.fds.get_mut(&fd) {
            Some(Fd::Node { at, .. }) => Ok(at),
            Some(_) => Err(Errno::Spipe),
            None => Err(Errno::Badf),
        }
    }

    fn readable(&self, fd: u32) -> Res<Ino> {
        match self.fd(fd)? {
            Fd::Node {
                ino, read: true, ..
            } => Ok(ino),
            _ => Err(Errno::Badf),
        }
    }

    fn writable(&self, fd: u32) -> Res<Ino> {
        match self.fd(fd)? {
            Fd::Node {
                ino, write: true, ..
            } => Ok(ino),
            _ => Err(Errno::Badf),
        }
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_nanos() as u64)
}

fn span(at: u32, len: u32) -> std::ops::Range<usize> {
    at as usize..at as usize + len as usize
}

fn bytes(mem: &[u8], at: u32, len: u32) -> Res<&[u8]> {
    mem.get(span(at, len)).ok_or(Errno::Fault)
}

fn bytes_mut(mem: &mut [u8], at: u32, len: u32) -> Res<&mut [u8]> {
    mem.get_mut(span(at, len)).ok_or(Errno::Fault)
}

fn put(mem: &mut [u8], at: u32, data: &[u8]) -> Res<()> {
    let end = at as usize + data.len();
    let to = mem.get_mut(at as usize..end).ok_or(Errno::Fault)?;
    to.copy_from_slice(data);
    Ok(())
}

fn word(mem: &[u8], at: u32) -> Res<u32> {
    let four = bytes(mem, at, 4)?;
    Ok(four.iter().rev().fold(0, |n, b| (n << 8) | u32::from(*b)))
}

fn long(mem: &[u8], at: u32) -> Res<u64> {
    let high = word(mem, at.checked_add(4).ok_or(Errno::Fault)?)?;
    Ok(u64::from(high) << 32 | u64::from(word(mem, at)?))
}

/// Una ruta. Solo UTF-8: los nombres salen después en la respuesta.
fn path(mem: &[u8], at: u32, len: u32) -> Res<&str> {
    let text = std::str::from_utf8(bytes(mem, at, len)?).map_err(|_| Errno::Ilseq)?;
    if text.contains('\0') {
        return Err(Errno::Inval);
    }
    Ok(text)
}

/// El pedazo número `i` de una lista de pedazos de memoria (`iovec`).
fn piece(mem: &[u8], list: u32, i: u32) -> Res<(u32, u32)> {
    let at = i.checked_mul(8).and_then(|n| n.checked_add(list));
    let at = at.ok_or(Errno::Fault)?;
    Ok((word(mem, at)?, word(mem, at.saturating_add(4))?))
}

/// Copia un archivo desde `at` a los pedazos de memoria que da Python. Termina con el archivo, aunque los pedazos
/// se repitan.
fn read(mem: &mut [u8], fs: &Fs, ino: Ino, at: u64, list: u32, count: u32) -> Res<u32> {
    let file = fs.bytes(ino)?;
    let from = usize::try_from(at).map_or(file.len(), |at| at.min(file.len()));
    let mut left = &file[from..];
    let mut done = 0;
    for i in 0..count {
        if left.is_empty() {
            break;
        }
        let (to, len) = piece(mem, list, i)?;
        let n = (len as usize).min(left.len());
        put(mem, to, &left[..n])?;
        left = &left[n..];
        done += n as u32;
    }
    Ok(done)
}

/// Escribe en un archivo lo que hay en los pedazos de memoria. Los topes del disco lo cortan.
fn write(mem: &[u8], fs: &mut Fs, ino: Ino, at: u64, list: u32, count: u32) -> Res<u32> {
    let (mut done, now) = (0u32, now());
    for i in 0..count {
        let (from, len) = piece(mem, list, i)?;
        let data = bytes(mem, from, len)?;
        let to = at.checked_add(u64::from(done)).ok_or(Errno::Nospc)?;
        match fs.write(ino, to, data, now) {
            Ok(()) => done += len,
            // Lo que entró, entró: el error sale en el pedido siguiente.
            Err(_) if done > 0 => break,
            Err(e) => return Err(e),
        }
    }
    Ok(done)
}

/// Escribe una lista de textos terminados en cero, y dónde empieza cada uno.
fn strings(mem: &mut [u8], list: &[String], pointers: u32, mut at: u32) -> Res<()> {
    for (i, text) in (0..).zip(list) {
        put(mem, pointers.saturating_add(i * 4), &at.to_le_bytes())?;
        put(mem, at, text.as_bytes())?;
        at = at.saturating_add(text.len() as u32);
        put(mem, at, &[0])?;
        at = at.saturating_add(1);
    }
    Ok(())
}

fn strings_size(mem: &mut [u8], list: &[String], count: u32, size: u32) -> Res<()> {
    let total: usize = list.iter().map(|t| t.len() + 1).sum();
    put(mem, count, &(list.len() as u32).to_le_bytes())?;
    put(mem, size, &(total as u32).to_le_bytes())
}

/// El tipo de un archivo, en los números de WASI.
fn kind(dir: bool) -> u8 {
    if dir {
        3
    } else {
        4
    }
}

fn put_stat(mem: &mut [u8], at: u32, stat: &Stat) -> Res<()> {
    let mut out = [0; 64];
    out[8..16].copy_from_slice(&stat.ino.to_le_bytes());
    out[16] = kind(stat.dir);
    out[24..32].copy_from_slice(&1u64.to_le_bytes());
    out[32..40].copy_from_slice(&stat.size.to_le_bytes());
    for time in [40, 48, 56] {
        out[time..time + 8].copy_from_slice(&stat.modified.to_le_bytes());
    }
    put(mem, at, &out)
}

/// La fecha que pide `utime`, si cambia la de modificación. La de acceso no se guarda.
fn stamp(modified: u64, flags: u32) -> Option<u64> {
    match flags {
        f if f & 8 != 0 => Some(now()),
        f if f & 4 != 0 => Some(modified),
        _ => None,
    }
}

/// Espera hasta que se cumpla lo primero que pide Python, sin pasarse del tiempo de la ejecución.
fn poll(cx: &Ctx, mem: &mut [u8], subs: u32, events: u32, count: u32) -> Res<u32> {
    /// Nadie espera más cosas a la vez, y así esto no puede tardar.
    const MAX: u32 = 1024;
    if count == 0 || count > MAX {
        return Err(Errno::Inval);
    }
    let mut asked = Vec::new();
    for i in 0..count {
        let sub = subs.checked_add(i * 48).ok_or(Errno::Fault)?;
        let sub = bytes(mem, sub, 48)?;
        let id = long(sub, 0)?;
        let wait = match sub[8] {
            0 => {
                let wait = long(sub, 24)?;
                let absolute = sub[40] & 1 != 0;
                let passed = match word(sub, 16)? {
                    _ if !absolute => 0,
                    0 => now(),
                    _ => cx.started.elapsed().as_nanos() as u64,
                };
                Duration::from_nanos(wait.saturating_sub(passed))
            }
            // Un archivo en memoria siempre está listo.
            _ => Duration::ZERO,
        };
        asked.push((id, sub[8], wait));
    }
    let first = asked.iter().map(|a| a.2).min().unwrap_or_default();
    std::thread::sleep(first.min(cx.deadline.saturating_duration_since(Instant::now())));
    let mut done = 0;
    for (id, tag, _) in asked.into_iter().filter(|a| a.2 <= first) {
        let mut event = [0; 32];
        event[..8].copy_from_slice(&id.to_le_bytes());
        event[10] = tag;
        let to = events.checked_add(done * 32).ok_or(Errno::Fault)?;
        put(mem, to, &event)?;
        done += 1;
    }
    Ok(done)
}

/// Registra funciones que devuelven un código de error de WASI. `$mem` es la memoria de Python y `$cx`, el estado.
macro_rules! calls {
    ($linker:ident, |$cx:ident, $mem:ident| $( fn $name:ident($($arg:ident: $ty:ty),*) $body:block )*) => {
        $(
            #[allow(unused_mut, unused_variables)]
            $linker.func_wrap(WASI, stringify!($name), |mut caller: Caller<'_, Ctx>, $($arg: $ty),*| -> i32 {
                let Some(memory) = caller.data().memory else {
                    return Errno::Fault as i32;
                };
                let ($mem, $cx) = memory.data_and_store_mut(&mut caller);
                let mut run = || -> Res<()> { $body };
                run().map_or_else(|e| e as i32, |()| 0)
            })?;
        )*
    };
}

pub fn link(linker: &mut Linker<Ctx>) -> wasmtime::Result<()> {
    linker.func_wrap(WASI, "proc_exit", |code: i32| -> wasmtime::Result<()> {
        Err(wasmtime::Error::new(Exit(code)))
    })?;
    calls! { linker, |cx, mem|
        fn args_sizes_get(count: u32, size: u32) { strings_size(mem, &cx.args, count, size) }
        fn args_get(pointers: u32, at: u32) { strings(mem, &cx.args, pointers, at) }
        fn environ_sizes_get(count: u32, size: u32) { strings_size(mem, &cx.env, count, size) }
        fn environ_get(pointers: u32, at: u32) { strings(mem, &cx.env, pointers, at) }

        fn clock_res_get(clock: u32, to: u32) { put(mem, to, &1000u64.to_le_bytes()) }
        fn clock_time_get(clock: u32, precision: u64, to: u32) {
            let time = match clock {
                0 => now(),
                _ => cx.started.elapsed().as_nanos() as u64,
            };
            put(mem, to, &time.to_le_bytes())
        }
        fn random_get(to: u32, len: u32) {
            let to = bytes_mut(mem, to, len)?;
            OsRng.try_fill_bytes(to).map_err(|_| Errno::Notsup)
        }
        fn sched_yield() { Ok(()) }
        fn poll_oneoff(subs: u32, events: u32, count: u32, done: u32) {
            let ready = poll(cx, mem, subs, events, count)?;
            put(mem, done, &ready.to_le_bytes())
        }

        fn fd_advise(fd: u32, at: u64, len: u64, advice: u32) { cx.ino(fd).map(drop) }
        fn fd_sync(fd: u32) { cx.fd(fd).map(drop) }
        fn fd_datasync(fd: u32) { cx.fd(fd).map(drop) }
        fn fd_close(fd: u32) {
            match cx.fds.remove(&fd).ok_or(Errno::Badf)? {
                Fd::Node { ino, .. } => cx.fs.close(ino),
                Fd::Zlib => drop(cx.streams.remove(&fd)),
                _ => {}
            }
            Ok(())
        }
        fn fd_fdstat_get(fd: u32, to: u32) {
            let mut out = [0; 24];
            // Una salida no es una terminal: tipo desconocido.
            if let Fd::Node { ino, append, .. } = cx.fd(fd)? {
                out[0] = kind(cx.fs.stat(ino)?.dir);
                out[2] = u8::from(append);
            }
            out[8..24].fill(0xff);
            put(mem, to, &out)
        }
        fn fd_fdstat_set_flags(fd: u32, flags: u32) {
            if let Some(Fd::Node { append, .. }) = cx.fds.get_mut(&fd) {
                *append = flags as u16 & APPEND != 0;
            }
            Ok(())
        }
        fn fd_filestat_get(fd: u32, to: u32) {
            let stat = match cx.fd(fd)? {
                Fd::Node { ino, .. } => cx.fs.stat(ino)?,
                _ => return put(mem, to, &[0; 64]),
            };
            put_stat(mem, to, &stat)
        }
        fn fd_filestat_set_size(fd: u32, size: u64) {
            let ino = cx.writable(fd)?;
            cx.fs.resize(ino, size, now())
        }
        fn fd_filestat_set_times(fd: u32, accessed: u64, modified: u64, flags: u32) {
            let ino = cx.ino(fd)?;
            stamp(modified, flags).map_or(Ok(()), |time| cx.fs.touch(ino, time))
        }
        fn fd_prestat_get(fd: u32, to: u32) {
            if fd != ROOT_FD {
                return Err(Errno::Badf);
            }
            put(mem, to, &[0, 0, 0, 0, 1, 0, 0, 0])
        }
        fn fd_prestat_dir_name(fd: u32, to: u32, len: u32) {
            if fd != ROOT_FD || len != 1 {
                return Err(Errno::Inval);
            }
            put(mem, to, b"/")
        }
        fn fd_read(fd: u32, list: u32, count: u32, done: u32) {
            if let Fd::In = cx.fd(fd)? {
                return put(mem, done, &[0; 4]);
            }
            let ino = cx.readable(fd)?;
            let at = *cx.position(fd)?;
            let n = read(mem, &cx.fs, ino, at, list, count)?;
            *cx.position(fd)? += u64::from(n);
            put(mem, done, &n.to_le_bytes())
        }
        fn fd_pread(fd: u32, list: u32, count: u32, at: u64, done: u32) {
            if let Some(stream) = cx.streams.get_mut(&fd) {
                let (to, len) = piece(mem, list, 0)?;
                let out = match at {
                    0 => stream.take(len as usize),
                    _ => vec![if stream.ended() { b'1' } else { b'0' }],
                };
                put(mem, to, &out)?;
                return put(mem, done, &(out.len() as u32).to_le_bytes());
            }
            let n = read(mem, &cx.fs, cx.readable(fd)?, at, list, count)?;
            put(mem, done, &n.to_le_bytes())
        }
        fn fd_write(fd: u32, list: u32, count: u32, done: u32) {
            let log = match cx.fd(fd)? {
                Fd::Out => &mut cx.out,
                Fd::Err => &mut cx.err,
                Fd::Node { ino, at, append, .. } => {
                    cx.writable(fd)?;
                    let at = if append { cx.fs.stat(ino)?.size } else { at };
                    let n = write(mem, &mut cx.fs, ino, at, list, count)?;
                    *cx.position(fd)? = at + u64::from(n);
                    return put(mem, done, &n.to_le_bytes());
                }
                Fd::In | Fd::Zlib => return Err(Errno::Badf),
            };
            let mut n = 0u32;
            for i in 0..count {
                let (from, len) = piece(mem, list, i)?;
                log.push(bytes(mem, from, len)?);
                n = n.saturating_add(len);
            }
            put(mem, done, &n.to_le_bytes())
        }
        fn fd_pwrite(fd: u32, list: u32, count: u32, at: u64, done: u32) {
            if let Some(stream) = cx.streams.get_mut(&fd) {
                let (from, len) = piece(mem, list, 0)?;
                let used = stream.feed(bytes(mem, from, len)?, at)?;
                return put(mem, done, &(used as u32).to_le_bytes());
            }
            let ino = cx.writable(fd)?;
            let n = write(mem, &mut cx.fs, ino, at, list, count)?;
            put(mem, done, &n.to_le_bytes())
        }
        fn fd_seek(fd: u32, by: i64, whence: u32, to: u32) {
            let base = match whence {
                0 => 0,
                1 => *cx.position(fd)?,
                2 => cx.position(fd).map(drop).and_then(|()| cx.fs.stat(cx.ino(fd)?))?.size,
                _ => return Err(Errno::Inval),
            };
            let at = base.checked_add_signed(by).filter(|at| *at <= i64::MAX as u64);
            let at = at.ok_or(Errno::Inval)?;
            *cx.position(fd)? = at;
            put(mem, to, &at.to_le_bytes())
        }
        fn fd_tell(fd: u32, to: u32) {
            let at = *cx.position(fd)?;
            put(mem, to, &at.to_le_bytes())
        }
        fn fd_readdir(fd: u32, to: u32, len: u32, after: u64, done: u32) {
            let ino = cx.ino(fd)?;
            let out = bytes_mut(mem, to, len)?;
            let mut n = 0;
            for (at, name, ino) in cx.fs.list(ino, after)? {
                let mut entry = [0; 24 + 255];
                entry[..8].copy_from_slice(&at.to_le_bytes());
                entry[8..16].copy_from_slice(&ino.to_le_bytes());
                entry[16..20].copy_from_slice(&(name.len() as u32).to_le_bytes());
                entry[20] = kind(cx.fs.stat(ino)?.dir);
                let size = 24 + name.len();
                entry[24..size].copy_from_slice(name.as_bytes());
                // El último puede ir cortado: así se sabe que hay más.
                let fits = size.min(out.len() - n);
                out[n..n + fits].copy_from_slice(&entry[..fits]);
                n += fits;
                if n == out.len() {
                    break;
                }
            }
            put(mem, done, &(n as u32).to_le_bytes())
        }

        fn path_open(fd: u32, look: u32, at: u32, len: u32, how: u32, rights: u64, inherited: u64, flags: u32, to: u32) {
            if cx.fds.len() >= MAX_OPEN {
                return Err(Errno::Mfile);
            }
            let (dir, path) = (cx.ino(fd)?, path(mem, at, len)?);
            let new = (0..).find(|n| !cx.fds.contains_key(n)).ok_or(Errno::Mfile)?;
            if let (ROOT, Some(name)) = (dir, path.strip_prefix(ZLIB)) {
                if cx.streams.len() >= MAX_STREAMS {
                    return Err(Errno::Mfile);
                }
                cx.streams.insert(new, Stream::open(name)?);
                cx.fds.insert(new, Fd::Zlib);
                return put(mem, to, &new.to_le_bytes());
            }
            let write = rights & RIGHT_WRITE != 0;
            let how = Open {
                create: how & 1 != 0,
                directory: how & 2 != 0,
                exclusive: how & 4 != 0,
                truncate: how & 8 != 0,
                write,
            };
            let ino = cx.fs.open(dir, path, how, now())?;
            let open = Fd::Node {
                ino,
                at: 0,
                read: rights & RIGHT_READ != 0,
                write,
                append: flags as u16 & APPEND != 0,
            };
            cx.fds.insert(new, open);
            put(mem, to, &new.to_le_bytes())
        }
        fn path_filestat_get(fd: u32, look: u32, at: u32, len: u32, to: u32) {
            let ino = cx.fs.find(cx.ino(fd)?, path(mem, at, len)?)?;
            put_stat(mem, to, &cx.fs.stat(ino)?)
        }
        fn path_filestat_set_times(fd: u32, look: u32, at: u32, len: u32, accessed: u64, modified: u64, flags: u32) {
            let ino = cx.fs.find(cx.ino(fd)?, path(mem, at, len)?)?;
            stamp(modified, flags).map_or(Ok(()), |time| cx.fs.touch(ino, time))
        }
        fn path_create_directory(fd: u32, at: u32, len: u32) {
            cx.fs.mkdir(cx.ino(fd)?, path(mem, at, len)?, now())
        }
        fn path_remove_directory(fd: u32, at: u32, len: u32) {
            cx.fs.remove(cx.ino(fd)?, path(mem, at, len)?, true)
        }
        fn path_unlink_file(fd: u32, at: u32, len: u32) {
            cx.fs.remove(cx.ino(fd)?, path(mem, at, len)?, false)
        }
        fn path_rename(fd: u32, at: u32, len: u32, new_fd: u32, new_at: u32, new_len: u32) {
            let from = (cx.ino(fd)?, path(mem, at, len)?);
            let to = (cx.ino(new_fd)?, path(mem, new_at, new_len)?);
            cx.fs.rename(from, to)
        }
        // Existe o no, pero nunca es un enlace.
        fn path_readlink(fd: u32, at: u32, len: u32, to: u32, size: u32, done: u32) {
            cx.fs.find(cx.ino(fd)?, path(mem, at, len)?)?;
            Err(Errno::Inval)
        }
        fn path_link(fd: u32, look: u32, at: u32, len: u32, new_fd: u32, new_at: u32, new_len: u32) { Err(Errno::Notsup) }
        fn path_symlink(at: u32, len: u32, fd: u32, new_at: u32, new_len: u32) { Err(Errno::Notsup) }

        fn sock_accept(fd: u32, flags: u32, to: u32) { Err(Errno::Notsup) }
        fn sock_recv(fd: u32, list: u32, count: u32, flags: u32, done: u32, out: u32) { Err(Errno::Notsup) }
        fn sock_send(fd: u32, list: u32, count: u32, flags: u32, done: u32) { Err(Errno::Notsup) }
        fn sock_shutdown(fd: u32, how: u32) { Err(Errno::Notsup) }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Una memoria con una lista de pedazos al principio.
    fn memory(pieces: &[(u32, u32)]) -> Vec<u8> {
        let mut mem = vec![0; 1024];
        for (i, (at, len)) in (0..).zip(pieces) {
            put(&mut mem, i * 8, &at.to_le_bytes()).unwrap();
            put(&mut mem, i * 8 + 4, &len.to_le_bytes()).unwrap();
        }
        mem
    }

    fn file(room: usize, data: &[u8]) -> (Fs, Ino) {
        let mut fs = Fs::new(room, 10);
        fs.save("f", data, 0).unwrap();
        let ino = fs.find(ROOT, "f").unwrap();
        (fs, ino)
    }

    #[test]
    fn addresses_out_of_memory_are_an_error() {
        let (mut fs, f) = file(1000, b"0123456789");
        for bad in [
            (1020, 5),
            (u32::MAX, 1),
            (0, u32::MAX),
            (u32::MAX, u32::MAX),
        ] {
            let mut mem = memory(&[bad]);
            assert_eq!(write(&mem, &mut fs, f, 0, 0, 1), Err(Errno::Fault));
            assert_eq!(path(&mem, bad.0, bad.1), Err(Errno::Fault));
            if bad.0 != 0 {
                assert_eq!(read(&mut mem, &fs, f, 0, 0, 1), Err(Errno::Fault));
            }
        }
        let mut mem = memory(&[]);
        for list in [1020, u32::MAX - 3, u32::MAX] {
            assert_eq!(read(&mut mem, &fs, f, 0, list, 1), Err(Errno::Fault));
            assert_eq!(write(&mem, &mut fs, f, 0, list, 1), Err(Errno::Fault));
            assert_eq!(long(&mem, list), Err(Errno::Fault));
            assert_eq!(put(&mut mem, list, &[0; 8]), Err(Errno::Fault));
        }
        assert_eq!(piece(&mem, 8, u32::MAX), Err(Errno::Fault));
        assert_eq!(fs.bytes(f), Ok(&b"0123456789"[..]));
    }

    #[test]
    fn repeated_pieces_end_with_the_file_or_the_disk() {
        let (mut fs, f) = file(1000, &[7; 100]);
        // La misma memoria muchas veces: la lista dice mucho más de lo que hay.
        let mut mem = memory(&[(512, 64); 60]);
        assert_eq!(read(&mut mem, &fs, f, 0, 0, 60), Ok(100));
        assert_eq!(read(&mut mem, &fs, f, 90, 0, 60), Ok(10));
        assert_eq!(read(&mut mem, &fs, f, u64::MAX, 0, 60), Ok(0));
        // Se escribe lo que entra, y después nada.
        assert_eq!(write(&mem, &mut fs, f, 100, 0, 60), Ok(14 * 64));
        assert_eq!(write(&mem, &mut fs, f, 996, 0, 60), Err(Errno::Nospc));
        assert_eq!(write(&mem, &mut fs, f, u64::MAX, 0, 60), Err(Errno::Nospc));
    }

    #[test]
    fn paths_are_clean_text() {
        let mut mem = memory(&[]);
        put(&mut mem, 0, b"a\xffb\0c").unwrap();
        assert_eq!(path(&mem, 0, 1), Ok("a"));
        assert_eq!(path(&mem, 0, 2), Err(Errno::Ilseq));
        assert_eq!(path(&mem, 2, 3), Err(Errno::Inval));
    }

    #[test]
    fn waiting_ends_with_the_run() {
        let limit = Duration::from_millis(50);
        let (fs, deadline) = (Fs::new(0, 0), Instant::now() + limit);
        let limits = StoreLimits::default();
        let cx = Ctx::new(fs, limits, Vec::new(), Vec::new(), 0, deadline);
        let mut mem = memory(&[]);
        put(&mut mem, 16, &1u32.to_le_bytes()).unwrap();
        put(&mut mem, 24, &u64::MAX.to_le_bytes()).unwrap();
        let started = Instant::now();
        assert_eq!(poll(&cx, &mut mem, 0, 512, 1), Ok(1));
        assert!(started.elapsed() < Duration::from_secs(5));
        for (subs, events, count) in [(0, 512, 0), (0, 512, 1 << 30)] {
            let got = poll(&cx, &mut mem, subs, events, count);
            assert_eq!(got, Err(Errno::Inval));
        }
        assert_eq!(poll(&cx, &mut mem, 1000, 0, 1), Err(Errno::Fault));
        assert_eq!(poll(&cx, &mut mem, 0, 1020, 1), Err(Errno::Fault));
    }
}
