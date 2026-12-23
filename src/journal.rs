//! Durable storage for a run's events.

use crate::Record;
use async_trait::async_trait;
use std::{
    fs::{File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

/// Where a run's events are kept. One journal holds one run.
#[async_trait]
pub trait Journal: Send {
    /// Events from earlier attempts at this run. Called once, first.
    async fn load(&mut self) -> io::Result<Vec<Record>>;

    /// Stores events. They must be durable when this returns, and after a
    /// crash the stored events must be a prefix of those appended.
    async fn append(&mut self, records: &[Record]) -> io::Result<()>;
}

/// A journal in a file, one JSON object per line.
///
/// Every append is synced. The file is locked while open, so two processes
/// cannot resume the same run.
pub struct FileJournal {
    file: Arc<Mutex<File>>,
    history: Vec<Record>,
}

impl FileJournal {
    /// Opens or creates a journal. An unfinished last line, left by a crash
    /// during an append, is removed.
    ///
    /// # Errors
    /// `WouldBlock` if another process has it open, `InvalidData` if a
    /// complete line cannot be understood.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;
        file.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "journal is in use")
            }
            TryLockError::Error(e) => e,
        })?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        let (history, valid) = parse(&data)?;
        if valid < data.len() {
            file.set_len(valid as u64)?;
            file.sync_all()?;
        }
        if data.is_empty() {
            let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
            File::open(dir.unwrap_or(Path::new(".")))?.sync_all()?;
        }
        Ok(Self {
            file: Arc::new(Mutex::new(file)),
            history,
        })
    }

    /// Reads a journal without locking or changing it.
    pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<Record>> {
        Ok(parse(&std::fs::read(path)?)?.0)
    }
}

/// Returns the records and the length of the part that is complete.
fn parse(data: &[u8]) -> io::Result<(Vec<Record>, usize)> {
    let valid = data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let lines = data[..valid].split_inclusive(|b| *b == b'\n').enumerate();
    let record = |(i, line): (usize, &[u8])| {
        serde_json::from_slice(line)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("line {}: {e}", i + 1)))
    };
    Ok((lines.map(record).collect::<io::Result<_>>()?, valid))
}

#[async_trait]
impl Journal for FileJournal {
    async fn load(&mut self) -> io::Result<Vec<Record>> {
        Ok(std::mem::take(&mut self.history))
    }

    async fn append(&mut self, records: &[Record]) -> io::Result<()> {
        let mut buf = Vec::new();
        for r in records {
            serde_json::to_writer(&mut buf, r)?;
            buf.push(b'\n');
        }
        let file = self.file.clone();
        let write = move || {
            let mut f = file.lock().unwrap_or_else(PoisonError::into_inner);
            f.write_all(&buf)?;
            f.sync_data()
        };
        tokio::task::spawn_blocking(write)
            .await
            .map_err(io::Error::other)?
    }
}

/// A journal in memory. Clones share the same events, so a test can drop one
/// run and resume it with another clone.
#[derive(Clone, Default)]
pub struct MemoryJournal(Arc<Mutex<Memory>>);

#[derive(Default)]
struct Memory {
    records: Vec<Record>,
    room: Option<usize>,
}

impl MemoryJournal {
    /// An empty journal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Lets `n` more events be stored, then fails. An append that does not
    /// fit is cut short, as a crash would leave it. `None` removes the limit.
    pub fn fail_after(&self, n: Option<usize>) {
        self.memory().room = n;
    }

    /// Everything stored so far.
    pub fn records(&self) -> Vec<Record> {
        self.memory().records.clone()
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl Journal for MemoryJournal {
    async fn load(&mut self) -> io::Result<Vec<Record>> {
        Ok(self.records())
    }

    async fn append(&mut self, records: &[Record]) -> io::Result<()> {
        let mut m = self.memory();
        let fits = m.room.map_or(records.len(), |r| r.min(records.len()));
        m.records.extend_from_slice(&records[..fits]);
        if let Some(room) = &mut m.room {
            *room -= fits;
        }
        if fits < records.len() {
            return Err(io::Error::other("simulated crash"));
        }
        Ok(())
    }
}
