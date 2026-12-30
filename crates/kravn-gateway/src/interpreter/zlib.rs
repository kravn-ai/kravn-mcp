//! `/dev/zlib`: comprime y descomprime para Python. CPython para WASI viene sin zlib, y un Excel es un zip. Del lado
//! de Python lo usa `zlib.py`.
//!
//! Cada archivo abierto es un flujo. Se le dan datos con `pwrite`, que puede tomar solo una parte, y se retira el
//! resultado con `pread`. Cada pedido hace una cantidad de trabajo acotada.

use super::fs::{Errno, Res};
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

/// Lo más que entra y sale en un pedido.
const CHUNK: usize = 256 << 10;

enum Codec {
    Pack(Compress),
    Unpack(Decompress),
}

pub struct Stream {
    codec: Codec,
    out: Vec<u8>,
    ended: bool,
}

impl Stream {
    /// `zlib-6` comprime con nivel 6 y `zlib-inflate` descomprime. Con `raw` en lugar de `zlib`, sin encabezado.
    pub fn open(name: &str) -> Res<Self> {
        let (format, action) = name.split_once('-').ok_or(Errno::Noent)?;
        let header = match format {
            "zlib" => true,
            "raw" => false,
            _ => return Err(Errno::Noent),
        };
        let codec = match action.parse() {
            Ok(level @ 0..=9) => Codec::Pack(Compress::new(Compression::new(level), header)),
            _ if action == "inflate" => Codec::Unpack(Decompress::new(header)),
            _ => return Err(Errno::Noent),
        };
        Ok(Self {
            codec,
            out: Vec::new(),
            ended: false,
        })
    }

    /// Toma datos y dice cuántos usó. `how` es, al comprimir, el modo de `flush` de zlib; al descomprimir, lo más
    /// que puede salir. Si quedó algo sin retirar, no toma nada.
    pub fn feed(&mut self, data: &[u8], how: u64) -> Res<usize> {
        if self.ended || !self.out.is_empty() {
            return Ok(0);
        }
        // Los datos que no entran se dejan para otro pedido, y ahí recién va el `flush`.
        let (data, whole) = match data.get(..CHUNK) {
            Some(part) => (part, part.len() == data.len()),
            None => (data, true),
        };
        let (used, status) = match &mut self.codec {
            Codec::Pack(codec) => {
                let flush = match how {
                    _ if !whole => FlushCompress::None,
                    0 => FlushCompress::None,
                    1 => FlushCompress::Partial,
                    2 => FlushCompress::Sync,
                    3 => FlushCompress::Full,
                    4 => FlushCompress::Finish,
                    _ => return Err(Errno::Inval),
                };
                self.out.reserve_exact(CHUNK);
                let before = codec.total_in();
                let status = codec.compress_vec(data, &mut self.out, flush);
                (codec.total_in() - before, status.map_err(|_| Errno::Inval)?)
            }
            Codec::Unpack(codec) => {
                self.out.reserve_exact(how.clamp(1, CHUNK as u64) as usize);
                let before = codec.total_in();
                let status = codec.decompress_vec(data, &mut self.out, FlushDecompress::None);
                (codec.total_in() - before, status.map_err(|_| Errno::Inval)?)
            }
        };
        self.ended = status == Status::StreamEnd;
        Ok(used as usize)
    }

    /// Retira hasta `max` bytes del resultado.
    pub fn take(&mut self, max: usize) -> Vec<u8> {
        if max >= self.out.len() {
            return std::mem::take(&mut self.out);
        }
        self.out.drain(..max).collect()
    }

    pub fn ended(&self) -> bool {
        self.ended && self.out.is_empty()
    }
}
