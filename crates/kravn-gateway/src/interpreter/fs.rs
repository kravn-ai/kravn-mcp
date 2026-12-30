//! El disco que ve Python: un árbol en memoria. No toca el del host, así que no hay ruta, enlace ni `..` que
//! salga de acá. No tiene enlaces: nadie los necesita para transformar archivos y son una fuente de problemas.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Los errores de WASI que usamos, con su número.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Errno {
    Badf = 8,
    Exist = 20,
    Fault = 21,
    Ilseq = 25,
    Inval = 28,
    Isdir = 31,
    Mfile = 33,
    Nametoolong = 37,
    Noent = 44,
    Nospc = 51,
    Notdir = 54,
    Notempty = 55,
    Notsup = 58,
    Rofs = 69,
    Spipe = 70,
}

pub type Res<T> = Result<T, Errno>;
pub type Ino = u64;

pub const ROOT: Ino = 1;
const MAX_NAME: usize = 255;
const MAX_PATH: usize = 4096;

#[derive(Clone)]
enum Body {
    Dir(Dir),
    File(Vec<u8>),
    /// De solo lectura, y compartido entre ejecuciones.
    Fixed(Arc<[u8]>),
}

/// Los nombres en el orden en que se crearon, como en Pyodide. El número de cada uno no cambia mientras exista:
/// se puede borrar en medio de un listado.
#[derive(Clone, Default)]
struct Dir {
    parent: Ino,
    names: HashMap<String, u64>,
    entries: BTreeMap<u64, (String, Ino)>,
    last: u64,
}

#[derive(Clone)]
struct Node {
    body: Body,
    /// En nanosegundos desde 1970.
    modified: u64,
    /// Es de la base: no se cambia, no se borra y no cuenta para los topes.
    fixed: bool,
    linked: bool,
    open: u32,
}

pub struct Stat {
    pub ino: Ino,
    pub dir: bool,
    pub size: u64,
    pub modified: u64,
}

/// Cómo abrir un archivo.
#[derive(Debug, Clone, Copy, Default)]
pub struct Open {
    pub create: bool,
    pub exclusive: bool,
    pub truncate: bool,
    pub directory: bool,
    pub write: bool,
}

#[derive(Clone)]
pub struct Fs {
    nodes: HashMap<Ino, Node>,
    last: Ino,
    /// Lo que queda libre: bytes de contenido y cantidad de archivos y carpetas.
    room: usize,
    slots: usize,
}

impl Fs {
    pub fn new(room: usize, slots: usize) -> Self {
        let root = Node {
            body: Body::Dir(Dir {
                parent: ROOT,
                ..Dir::default()
            }),
            modified: 0,
            fixed: false,
            linked: true,
            open: 0,
        };
        Self {
            nodes: HashMap::from([(ROOT, root)]),
            last: ROOT,
            room,
            slots,
        }
    }

    /// Lo que hay hasta ahora pasa a ser la base: de solo lectura, compartida por las copias y fuera de los topes,
    /// que empiezan de nuevo. La raíz queda abierta, para que se puedan crear carpetas al lado.
    pub fn freeze(&mut self, room: usize, slots: usize) {
        for (ino, node) in &mut self.nodes {
            if let Body::File(bytes) = &mut node.body {
                node.body = Body::Fixed(std::mem::take(bytes).into());
            }
            node.fixed = *ino != ROOT;
            node.open = 0;
        }
        self.nodes.retain(|_, node| node.linked);
        (self.room, self.slots) = (room, slots);
    }

    fn node(&self, ino: Ino) -> Res<&Node> {
        self.nodes.get(&ino).ok_or(Errno::Noent)
    }

    fn node_mut(&mut self, ino: Ino) -> Res<&mut Node> {
        self.nodes.get_mut(&ino).ok_or(Errno::Noent)
    }

    fn dir(&self, ino: Ino) -> Res<&Dir> {
        match &self.node(ino)?.body {
            Body::Dir(dir) => Ok(dir),
            _ => Err(Errno::Notdir),
        }
    }

    /// Una carpeta, para cambiar lo que tiene. Una borrada que sigue abierta no acepta nada nuevo.
    fn dir_mut(&mut self, ino: Ino) -> Res<&mut Dir> {
        let node = self.node_mut(ino)?;
        match &mut node.body {
            Body::Dir(_) if node.fixed => Err(Errno::Rofs),
            Body::Dir(_) if !node.linked => Err(Errno::Noent),
            Body::Dir(dir) => Ok(dir),
            _ => Err(Errno::Notdir),
        }
    }

    fn child(&self, dir: Ino, name: &str) -> Res<Ino> {
        let dir = self.dir(dir)?;
        let at = dir.names.get(name).ok_or(Errno::Noent)?;
        Ok(dir.entries.get(at).ok_or(Errno::Noent)?.1)
    }

    /// Lo que hay en una ruta. `..` en la raíz es la raíz.
    pub fn find(&self, from: Ino, path: &str) -> Res<Ino> {
        if path.len() > MAX_PATH {
            return Err(Errno::Nametoolong);
        }
        let mut at = if path.starts_with('/') { ROOT } else { from };
        for part in path.split('/') {
            at = match part {
                "" | "." => self.dir(at).map(|_| at)?,
                ".." => self.dir(at)?.parent,
                name => self.child(at, name)?,
            };
        }
        Ok(at)
    }

    /// La carpeta donde está, o estaría, el último nombre de una ruta.
    fn split<'a>(&self, from: Ino, path: &'a str) -> Res<(Ino, &'a str)> {
        let path = path.trim_end_matches('/');
        let (parent, name) = match path.rfind('/') {
            Some(i) => (self.find(from, &path[..=i])?, &path[i + 1..]),
            None => (from, path),
        };
        match name {
            "" | "." | ".." => Err(Errno::Inval),
            _ if name.len() > MAX_NAME => Err(Errno::Nametoolong),
            _ => Ok((parent, name)),
        }
    }

    fn link(&mut self, dir: Ino, name: &str, ino: Ino) -> Res<()> {
        let dir = self.dir_mut(dir)?;
        dir.last += 1;
        dir.names.insert(name.to_owned(), dir.last);
        dir.entries.insert(dir.last, (name.to_owned(), ino));
        Ok(())
    }

    fn unlink(&mut self, dir: Ino, name: &str) -> Res<()> {
        let dir = self.dir_mut(dir)?;
        let at = dir.names.remove(name).ok_or(Errno::Noent)?;
        dir.entries.remove(&at);
        Ok(())
    }

    fn create(&mut self, dir: Ino, name: &str, body: Body, now: u64) -> Res<Ino> {
        self.dir_mut(dir)?;
        self.slots = self.slots.checked_sub(1).ok_or(Errno::Nospc)?;
        self.last += 1;
        let node = Node {
            body,
            modified: now,
            fixed: false,
            linked: true,
            open: 0,
        };
        self.nodes.insert(self.last, node);
        self.link(dir, name, self.last)?;
        Ok(self.last)
    }

    /// Saca un nodo sin nombre que nadie tiene abierto, y devuelve su lugar.
    fn reap(&mut self, ino: Ino) {
        let Some(node) = self.nodes.get(&ino) else {
            return;
        };
        if node.linked || node.open > 0 {
            return;
        }
        if let Body::File(bytes) = &node.body {
            self.room += bytes.len();
        }
        self.slots += 1;
        self.nodes.remove(&ino);
    }

    /// Le quita el nombre a algo que se puede borrar.
    fn detach(&mut self, dir: Ino, name: &str, ino: Ino) -> Res<()> {
        if self.node(ino)?.fixed {
            return Err(Errno::Rofs);
        }
        self.unlink(dir, name)?;
        self.node_mut(ino)?.linked = false;
        self.reap(ino);
        Ok(())
    }

    pub fn stat(&self, ino: Ino) -> Res<Stat> {
        let node = self.node(ino)?;
        Ok(Stat {
            ino,
            dir: matches!(node.body, Body::Dir(_)),
            size: match &node.body {
                Body::Dir(_) => 0,
                Body::File(bytes) => bytes.len() as u64,
                Body::Fixed(bytes) => bytes.len() as u64,
            },
            modified: node.modified,
        })
    }

    pub fn touch(&mut self, ino: Ino, modified: u64) -> Res<()> {
        let node = self.node_mut(ino)?;
        if node.fixed {
            return Err(Errno::Rofs);
        }
        node.modified = modified;
        Ok(())
    }

    pub fn open(&mut self, from: Ino, path: &str, how: Open, now: u64) -> Res<Ino> {
        let ino = match self.find(from, path) {
            Ok(_) if how.create && how.exclusive => return Err(Errno::Exist),
            Ok(ino) => ino,
            Err(Errno::Noent) if how.create && !how.directory => {
                let (dir, name) = self.split(from, path)?;
                if path.ends_with('/') {
                    return Err(Errno::Isdir);
                }
                self.create(dir, name, Body::File(Vec::new()), now)?
            }
            Err(e) => return Err(e),
        };
        let node = self.node(ino)?;
        match &node.body {
            Body::Dir(_) if how.write || how.truncate => return Err(Errno::Isdir),
            Body::Dir(_) => {}
            _ if how.directory => return Err(Errno::Notdir),
            _ if node.fixed && (how.write || how.truncate) => return Err(Errno::Rofs),
            _ => {}
        }
        if how.truncate {
            self.resize(ino, 0, now)?;
        }
        self.node_mut(ino)?.open += 1;
        Ok(ino)
    }

    pub fn close(&mut self, ino: Ino) {
        if let Some(node) = self.nodes.get_mut(&ino) {
            node.open = node.open.saturating_sub(1);
            self.reap(ino);
        }
    }

    pub fn bytes(&self, ino: Ino) -> Res<&[u8]> {
        match &self.node(ino)?.body {
            Body::Dir(_) => Err(Errno::Isdir),
            Body::File(bytes) => Ok(bytes),
            Body::Fixed(bytes) => Ok(bytes),
        }
    }

    /// Cambia el tamaño. Los huecos se cuentan enteros: acá no hay archivos dispersos.
    pub fn resize(&mut self, ino: Ino, size: u64, now: u64) -> Res<()> {
        let room = self.room;
        let node = self.node_mut(ino)?;
        let Body::File(bytes) = &mut node.body else {
            return Err(Errno::Inval);
        };
        let size = usize::try_from(size).map_err(|_| Errno::Nospc)?;
        let left = (room + bytes.len()).checked_sub(size).ok_or(Errno::Nospc)?;
        bytes.resize(size, 0);
        // Lo que se cuenta es el tamaño: achicar un archivo tiene que devolver la memoria.
        if bytes.capacity() / 2 > size {
            bytes.shrink_to_fit();
        }
        node.modified = now;
        self.room = left;
        Ok(())
    }

    pub fn write(&mut self, ino: Ino, at: u64, data: &[u8], now: u64) -> Res<()> {
        if data.is_empty() {
            return Ok(());
        }
        let end = at.checked_add(data.len() as u64).ok_or(Errno::Nospc)?;
        if end > self.stat(ino)?.size {
            self.resize(ino, end, now)?;
        }
        let node = self.node_mut(ino)?;
        let Body::File(bytes) = &mut node.body else {
            return Err(Errno::Inval);
        };
        // Entra en `usize`: el archivo ya mide por lo menos `end`.
        bytes[at as usize..end as usize].copy_from_slice(data);
        node.modified = now;
        Ok(())
    }

    pub fn mkdir(&mut self, from: Ino, path: &str, now: u64) -> Res<()> {
        match self.find(from, path) {
            Ok(_) => return Err(Errno::Exist),
            Err(Errno::Noent) => {}
            Err(e) => return Err(e),
        }
        let (parent, name) = self.split(from, path)?;
        let dir = Dir {
            parent,
            ..Dir::default()
        };
        self.create(parent, name, Body::Dir(dir), now)?;
        Ok(())
    }

    pub fn remove(&mut self, from: Ino, path: &str, want_dir: bool) -> Res<()> {
        let (dir, name) = self.split(from, path)?;
        let ino = self.child(dir, name)?;
        match (&self.node(ino)?.body, want_dir) {
            (Body::Dir(d), true) if !d.names.is_empty() => return Err(Errno::Notempty),
            (Body::Dir(_), false) => return Err(Errno::Isdir),
            (Body::File(_) | Body::Fixed(_), true) => return Err(Errno::Notdir),
            _ => {}
        }
        self.detach(dir, name, ino)
    }

    pub fn rename(&mut self, from: (Ino, &str), to: (Ino, &str)) -> Res<()> {
        let (old_dir, old_name) = self.split(from.0, from.1)?;
        let (new_dir, new_name) = self.split(to.0, to.1)?;
        let ino = self.child(old_dir, old_name)?;
        if self.node(ino)?.fixed {
            return Err(Errno::Rofs);
        }
        self.dir_mut(old_dir)?;
        self.dir_mut(new_dir)?;
        let moves_dir = self.dir(ino).is_ok();
        // Una carpeta no se puede meter adentro de sí misma: quedaría suelta, con su lugar ocupado.
        let mut up = new_dir;
        while moves_dir && up != ROOT {
            if up == ino {
                return Err(Errno::Inval);
            }
            up = self.dir(up)?.parent;
        }
        match self.child(new_dir, new_name) {
            Ok(same) if same == ino => return Ok(()),
            Ok(_) => self.remove(new_dir, new_name, moves_dir)?,
            Err(Errno::Noent) => {}
            Err(e) => return Err(e),
        }
        self.unlink(old_dir, old_name)?;
        self.link(new_dir, new_name, ino)?;
        if let Body::Dir(dir) = &mut self.node_mut(ino)?.body {
            dir.parent = new_dir;
        }
        Ok(())
    }

    /// Crea un archivo con lo que trae, o cambia el que está.
    pub fn save(&mut self, path: &str, data: &[u8], now: u64) -> Res<()> {
        let how = Open {
            create: true,
            truncate: true,
            write: true,
            ..Open::default()
        };
        let ino = self.open(ROOT, path, how, now)?;
        let done = self.write(ino, 0, data, now);
        self.close(ino);
        done
    }

    /// Lo que hay en una carpeta después de `after`: el lugar de cada uno, su nombre y su nodo.
    pub fn list(&self, dir: Ino, after: u64) -> Res<impl Iterator<Item = (u64, &str, Ino)>> {
        let rest = self.dir(dir)?.entries.range(after.saturating_add(1)..);
        Ok(rest.map(|(at, (name, ino))| (*at, name.as_str(), *ino)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WRITE: Open = Open {
        create: true,
        exclusive: false,
        truncate: false,
        directory: false,
        write: true,
    };

    fn names(fs: &Fs, path: &str) -> Vec<String> {
        let dir = fs.find(ROOT, path).unwrap();
        let all = fs.list(dir, 0).unwrap();
        all.map(|(_, name, _)| name.to_owned()).collect()
    }

    #[test]
    fn paths_stay_inside() {
        let mut fs = Fs::new(100, 100);
        fs.mkdir(ROOT, "/a", 0).unwrap();
        fs.mkdir(ROOT, "a/b/", 0).unwrap();
        fs.save("a/b/f", b"x", 0).unwrap();
        let b = fs.find(ROOT, "a/b").unwrap();
        for path in ["../../../..", "/..", "/", "/a/..", "../b/./../.."] {
            assert_eq!(fs.find(b, path), Ok(ROOT), "{path}");
        }
        assert_eq!(fs.find(b, "../../a//b/f"), fs.find(ROOT, "/a/b/f"));
        assert_eq!(fs.find(b, "f/"), Err(Errno::Notdir));
        assert_eq!(fs.find(b, "f/.."), Err(Errno::Notdir));
        assert_eq!(fs.find(b, &"a/".repeat(5000)), Err(Errno::Nametoolong));
        for path in ["", ".", "..", "/", "a/.."] {
            assert_eq!(fs.remove(ROOT, path, true), Err(Errno::Inval), "{path}");
        }
    }

    #[test]
    fn what_is_freed_comes_back() {
        let mut fs = Fs::new(100, 3);
        let f = fs.open(ROOT, "f", WRITE, 0).unwrap();
        fs.write(f, 50, b"0123456789", 0).unwrap();
        assert_eq!((fs.room, fs.slots), (40, 2));
        assert_eq!(fs.bytes(f).unwrap()[..50], [0; 50]);
        assert_eq!(fs.write(f, 95, b"0123456789", 0), Err(Errno::Nospc));
        assert_eq!(fs.write(f, u64::MAX, b"01", 0), Err(Errno::Nospc));
        assert_eq!(fs.resize(f, u64::MAX, 0), Err(Errno::Nospc));
        // Borrado pero abierto: ocupa lugar hasta que se cierra, y nadie más lo encuentra.
        fs.remove(ROOT, "f", false).unwrap();
        assert_eq!(fs.find(ROOT, "f"), Err(Errno::Noent));
        assert_eq!((fs.room, fs.slots), (40, 2));
        fs.write(f, 0, b"x", 0).unwrap();
        fs.close(f);
        assert_eq!((fs.room, fs.slots), (100, 3));
        assert_eq!(fs.nodes.len(), 1);
        assert!(fs.bytes(f).is_err());
        fs.close(f);

        // Pisar un archivo al mover otro también.
        fs.save("a", b"aaaa", 0).unwrap();
        fs.save("b", b"bb", 0).unwrap();
        fs.rename((ROOT, "a"), (ROOT, "b")).unwrap();
        assert_eq!((fs.room, fs.slots), (96, 2));
        assert_eq!(names(&fs, "/"), ["b"]);
        fs.rename((ROOT, "b"), (ROOT, "/b")).unwrap();
        assert_eq!(names(&fs, "/"), ["b"]);
    }

    #[test]
    fn shrinking_a_file_gives_the_memory_back() {
        let mut fs = Fs::new(10 << 20, 3);
        fs.save("f", &vec![1; 10 << 20], 0).unwrap();
        let f = fs.find(ROOT, "f").unwrap();
        fs.resize(f, 1, 0).unwrap();
        let Body::File(bytes) = &fs.nodes[&f].body else {
            panic!()
        };
        assert!(bytes.capacity() < 100, "{}", bytes.capacity());
    }

    #[test]
    fn folders_cannot_be_lost() {
        let mut fs = Fs::new(100, 100);
        fs.mkdir(ROOT, "a", 0).unwrap();
        fs.mkdir(ROOT, "a/b", 0).unwrap();
        fs.mkdir(ROOT, "c", 0).unwrap();
        for to in ["a/x", "a/b/x"] {
            let moved = fs.rename((ROOT, "a"), (ROOT, to));
            assert_eq!(moved, Err(Errno::Inval));
        }
        assert_eq!(fs.remove(ROOT, "a", true), Err(Errno::Notempty));
        let full = fs.rename((ROOT, "c"), (ROOT, "a"));
        assert_eq!(full, Err(Errno::Notempty));
        fs.rename((ROOT, "a/b"), (ROOT, "c")).unwrap();
        let moved = fs.find(ROOT, "c").unwrap();
        assert_eq!(fs.find(moved, ".."), Ok(ROOT));

        // En una borrada que sigue abierta no se puede dejar nada.
        let how = Open {
            directory: true,
            ..Open::default()
        };
        let gone = fs.open(ROOT, "c", how, 0).unwrap();
        fs.remove(ROOT, "c", true).unwrap();
        assert_eq!(fs.mkdir(gone, "x", 0), Err(Errno::Noent));
        assert_eq!(fs.open(gone, "x", WRITE, 0), Err(Errno::Noent));
    }

    #[test]
    fn a_listing_survives_changes() {
        let mut fs = Fs::new(100, 100);
        for name in ["z", "a", "m", "b"] {
            fs.save(name, b"", 0).unwrap();
        }
        assert_eq!(names(&fs, "/"), ["z", "a", "m", "b"]);
        let second = fs.list(ROOT, 0).unwrap().nth(1).unwrap().0;
        fs.remove(ROOT, "z", false).unwrap();
        fs.remove(ROOT, "a", false).unwrap();
        fs.save("n", b"", 0).unwrap();
        let rest: Vec<_> = fs.list(ROOT, second).unwrap().map(|e| e.1).collect();
        assert_eq!(rest, ["m", "b", "n"]);
        assert_eq!(fs.list(ROOT, u64::MAX).unwrap().count(), 0);
    }

    #[test]
    fn the_base_does_not_change() {
        let mut fs = Fs::new(100, 100);
        fs.mkdir(ROOT, "lib", 0).unwrap();
        fs.save("lib/a", b"original", 0).unwrap();
        fs.freeze(10, 10);
        let a = fs.find(ROOT, "lib/a").unwrap();
        let truncate = Open {
            truncate: true,
            ..Open::default()
        };
        let (rofs, how) = (Some(Errno::Rofs), Open::default());
        assert_eq!(fs.open(ROOT, "lib/a", WRITE, 0).err(), rofs);
        assert_eq!(fs.open(ROOT, "lib/a", truncate, 0).err(), rofs);
        assert_eq!(fs.open(ROOT, "lib/b", WRITE, 0).err(), rofs);
        assert_eq!(fs.mkdir(ROOT, "lib/b", 0).err(), rofs);
        assert_eq!(fs.touch(a, 5).err(), rofs);
        assert_eq!(fs.remove(ROOT, "lib/a", false).err(), rofs);
        assert_eq!(fs.rename((ROOT, "lib"), (ROOT, "x")).err(), rofs);
        assert!(fs.write(a, 0, b"x", 0).is_err() && fs.resize(a, 0, 0).is_err());
        assert_eq!(fs.open(ROOT, "lib/a", how, 0), Ok(a));
        assert_eq!(fs.bytes(a), Ok(&b"original"[..]));
        assert_eq!((fs.room, fs.slots), (10, 10));
    }
}
