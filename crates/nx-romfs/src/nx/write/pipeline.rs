//! Stream prepared RomFS files in order. Only the importer thread calls
//! progress/JNI. Each lane has at most two 1 MiB buffers in flight.
use super::{Stream, Worker, blocks::BLOCK, dnca::Part, invalid};
use crate::nx::sha256::Sha256;
use std::{io, sync::mpsc::sync_channel, thread};

const MIB: usize = 1 << 20;
struct File {
    node: super::Handle,
    start: u64,
    len: u64,
}
// SAFETY: v2 prepares every node before spawning. The scoped readers
// use distinct scratch and never access the importer's mutable job.
unsafe impl Sync for File {}

struct Batch {
    data: Vec<u8>,
    blocks: Vec<u8>,
    read: usize,
}

impl Batch {
    fn new() -> Self {
        Self {
            data: vec![0; MIB],
            blocks: Vec::with_capacity(MIB / BLOCK * 32),
            read: 0,
        }
    }

    fn fill(
        &mut self,
        files: &[File],
        prefix: &[u8],
        worker: Worker,
        start: u64,
        end: u64,
    ) -> io::Result<()> {
        let n = (end - start) as usize;
        self.data.truncate(n);
        let mut used = prefix.len().saturating_sub(start as usize).min(n);
        if used > 0 {
            self.data[..used].copy_from_slice(&prefix[start as usize..start as usize + used]);
        }
        self.read = 0;
        for (file, rel, range) in spans(files, start, end) {
            self.data[used..range.start].fill(0);
            used = range.end;
            let bytes = &mut self.data[range];
            if unsafe { worker(file.node, rel, bytes.as_mut_ptr(), bytes.len()) } != 0 {
                return Err(invalid("NX source read failed or stopped"));
            }
            self.read += bytes.len();
        }
        self.data[used..].fill(0);
        self.blocks.clear();
        for block in self.data.chunks(BLOCK) {
            if block.len() == BLOCK {
                self.blocks.extend(Sha256::digest(block));
            } else {
                let mut last = vec![0; BLOCK];
                last[..block.len()].copy_from_slice(block);
                self.blocks.extend(Sha256::digest(&last));
            }
        }
        Ok(())
    }
}

// A batch can start or end in the middle of any file. File digests skip
// alignment gaps, while IVFC covers every byte including zero padding.
fn spans(
    files: &[File],
    start: u64,
    end: u64,
) -> impl Iterator<Item = (&File, u64, std::ops::Range<usize>)> {
    let first = files.partition_point(|f| f.start + f.len <= start);
    files[first..]
        .iter()
        .take_while(move |f| f.start < end)
        .map(move |f| {
            let a = f.start.max(start);
            let b = (f.start + f.len).min(end);
            (f, a - f.start, (a - start) as usize..(b - start) as usize)
        })
}

pub(super) fn stream(
    parts: &[Part],
    worker: Worker,
    progress: Stream,
    mut consume: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let [Part::Bytes(prefix), rest @ ..] = parts else {
        return Err(invalid("missing NX RomFS header"));
    };
    let mut files = Vec::new();
    let mut size = prefix.len() as u64;
    for part in rest {
        match part {
            Part::Source(len, s) if *len > 0 => {
                if unsafe { worker(s.node, 0, std::ptr::null_mut(), 0) } != 0 {
                    return Err(invalid("cannot prepare NX input"));
                }
                files.push(File {
                    node: s.node,
                    start: size,
                    len: *len,
                });
            }
            Part::Zero(_) | Part::Source(..) => (),
            _ => return Err(invalid("unexpected NX source layout")),
        }
        size += part.len();
    }
    let jobs = size.div_ceil(MIB as u64) as usize;
    let lanes = thread::available_parallelism()
        .map_or(1, usize::from)
        .clamp(1, 4)
        .min(jobs);
    let files = files.as_slice();
    thread::scope(|scope| {
        let mut queues = Vec::new();
        let mut recycle = Vec::new();
        for lane in 0..lanes {
            let (send, recv) = sync_channel(1);
            let (back, free) = sync_channel(2);
            back.send(Batch::new()).unwrap();
            back.send(Batch::new()).unwrap();
            thread::Builder::new()
                .name("nx-read".into())
                .spawn_scoped(scope, move || {
                    for i in (lane..jobs).step_by(lanes) {
                        let Ok(mut b) = free.recv() else { return };
                        let start = i as u64 * MIB as u64;
                        let result =
                            b.fill(files, prefix, worker, start, (start + MIB as u64).min(size));
                        if send.send(result.map(|_| b)).is_err() {
                            return;
                        }
                    }
                })?;
            queues.push(recv);
            recycle.push(back);
        }
        // Consume batches in order on a separate SHA stream. A buffer returns
        // to its reader only after both the writer and the hasher finish.
        let (send, recv) = sync_channel::<Batch>(lanes);
        let hasher = thread::Builder::new()
            .name("nx-file-sha".into())
            .spawn_scoped(scope, move || {
                let keep = files.len() <= (8 << 20) / 48;
                let mut sums = Vec::new();
                let mut hash = Sha256::new();
                for (i, b) in recv.into_iter().enumerate() {
                    if keep {
                        let start = i as u64 * MIB as u64;
                        for (f, rel, range) in spans(files, start, start + b.data.len() as u64) {
                            let bytes = &b.data[range];
                            hash.update(bytes);
                            if rel + bytes.len() as u64 == f.len {
                                sums.extend(f.start.to_le_bytes());
                                sums.extend(f.len.to_le_bytes());
                                sums.extend(hash.finalize());
                                hash = Sha256::new();
                            }
                        }
                    }
                    let _ = recycle[i % lanes].send(b);
                }
                sums
            })?;
        let mut table = Vec::with_capacity(size.div_ceil(BLOCK as u64) as usize * 32);
        for i in 0..jobs {
            let b = queues[i % lanes]
                .recv()
                .map_err(|_| invalid("NX reader stopped"))??;
            if unsafe {
                (progress.read)(
                    progress.job,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    b.read,
                )
            } != 0
            {
                return Err(invalid("NX import stopped"));
            }
            consume(&b.data)?;
            table.extend_from_slice(&b.blocks);
            send.send(b)
                .map_err(|_| invalid("NX file hasher stopped"))?;
        }
        drop(send);
        let sums = hasher
            .join()
            .map_err(|_| invalid("NX file hasher stopped"))?;
        Ok((table, sums))
    })
}
