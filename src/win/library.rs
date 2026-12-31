//! One owner for SQLite. Full bodies and paths are protected before they reach
//! SQLite (including its rollback journal). No plaintext search index.
use rusqlite::{Connection, params};
use std::{
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const TEXT: i32 = 0;
pub const PACKED: i32 = 1;
pub const FILE: i32 = 2;
pub const PHRASE: i32 = 3;
pub const PAGE: usize = 30;

#[derive(Default, Debug)]
pub struct Record {
    pub id: i32,
    pub kind: i32,
    pub name: String,
    pub value: String,
    pub mode: i32,
    pub pinned: bool,
    pub status: String,
    pub meta: String,
}
pub enum Request {
    Save(Record),
    Get(i32, String),
    Toggle(i32),
    Verify(i32),
    Delete(i32),
    Clear(i32),
    Query {
        seq: usize,
        group: i32,
        term: String,
        page: usize,
    },
    Pins,
}
pub enum Reply {
    Changed,
    Loaded(Record, String),
    List(usize, Vec<Record>),
    Pins(Vec<Record>),
    Error(String),
}

pub struct Library {
    send: Option<Sender<Request>>,
    pub recv: Receiver<Reply>,
    seq: Arc<AtomicUsize>,
    worker: Option<JoinHandle<()>>,
}
impl Library {
    pub fn open() -> Self {
        let (send, requests) = mpsc::channel();
        let (reply, recv) = mpsc::channel();
        let reply = super::UiSender(reply);
        let seq = Arc::new(AtomicUsize::new(0));
        let generation = seq.clone();
        let worker = thread::spawn(move || {
            let conn = match database() {
                Ok(c) => c,
                Err(e) => {
                    let _ = reply.send(Reply::Error(format!("无法打开本地历史库 · {e}")));
                    return;
                }
            };
            for req in requests {
                let response = run(&conn, req, &generation)
                    .unwrap_or_else(|e| Reply::Error(format!("历史库操作失败 · {e}")));
                if reply.send(response).is_err() {
                    break;
                }
            }
        });
        Self {
            send: Some(send),
            recv,
            seq,
            worker: Some(worker),
        }
    }
    pub fn request(&self, req: Request) -> std::io::Result<()> {
        self.send
            .as_ref()
            .unwrap()
            .send(req)
            .map_err(|_| std::io::Error::other("本地历史库不可用，数据未保存"))
    }
    pub fn query(&self, group: i32, term: String, page: usize) -> std::io::Result<()> {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.request(Request::Query {
            seq,
            group,
            term,
            page,
        })
    }
    pub fn current(&self, seq: usize) -> bool {
        self.seq.load(Ordering::Relaxed) == seq
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        self.seq.fetch_add(1, Ordering::Relaxed);
        self.send.take();
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
    }
}

fn database() -> Result<Connection> {
    let path =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("请检查用户的本地应用数据目录")?)
            .join("TypeRelay");
    std::fs::create_dir_all(&path)?;
    let db = Connection::open(path.join("library.sqlite3"))?;
    initialize(&db)?;
    Ok(db)
}
fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "PRAGMA secure_delete=ON;
      CREATE TABLE IF NOT EXISTS items (
        id INTEGER PRIMARY KEY AUTOINCREMENT, kind INTEGER NOT NULL, payload BLOB NOT NULL,
        mode INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0, status TEXT NOT NULL,
        counts TEXT NOT NULL, created TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
      );
      CREATE INDEX IF NOT EXISTS by_kind ON items(kind,pinned DESC,id DESC);",
    )?;
    Ok(())
}

fn protect(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // DPAPI owns the output on success. Restrict it to the current user.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let buf = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(buf)
    }
}
fn decode(row: &rusqlite::Row<'_>) -> Result<Record> {
    let raw = protect(row.get_ref(2)?.as_blob()?, false)?;
    let (name, value) = std::str::from_utf8(&raw)?
        .split_once('\0')
        .ok_or("记录不完整")?;
    let time: String = row.get(7)?;
    let counts: String = row.get(6)?;
    Ok(Record {
        id: row.get(0)?,
        kind: row.get(1)?,
        name: name.into(),
        value: value.into(),
        mode: row.get(3)?,
        pinned: row.get(4)?,
        status: row.get(5)?,
        meta: format!("{time}  {counts}"),
    })
}
const COLUMNS: &str = "SELECT id,kind,payload,mode,pinned,status,counts,strftime('%Y-%m-%d %H:%M',created,'localtime') FROM items";
fn run(db: &Connection, req: Request, generation: &AtomicUsize) -> Result<Reply> {
    match req {
        Request::Save(r) => {
            let mut raw = r.name.into_bytes();
            raw.push(0);
            raw.extend_from_slice(r.value.as_bytes());
            let blob = protect(&raw, true)?;
            if r.id == 0 {
                db.execute(
                    "INSERT INTO items(kind,payload,mode,pinned,status,counts) VALUES(?,?,?,?,?,?)",
                    params![r.kind, blob, r.mode, r.pinned, r.status, r.meta],
                )?;
            } else {
                db.execute(
                    "UPDATE items SET payload=? WHERE id=? AND kind=3",
                    params![blob, r.id],
                )?;
            }
        }
        Request::Toggle(id) => {
            db.execute(
                "UPDATE items SET pinned=NOT pinned WHERE id=? AND kind=3",
                [id],
            )?;
        }
        Request::Verify(id) => {
            db.execute(
                "UPDATE items SET status='已核对' WHERE id=? AND kind IN (1,2) AND status='待核对'",
                [id],
            )?;
        }
        Request::Delete(id) => {
            db.execute("DELETE FROM items WHERE id=?", [id])?;
        }
        Request::Clear(group) => {
            db.execute(
                if group == FILE {
                    "DELETE FROM items WHERE kind=2"
                } else {
                    "DELETE FROM items WHERE kind IN (0,1)"
                },
                [],
            )?;
        }
        Request::Get(id, action) => {
            let mut stmt = db.prepare(&format!("{COLUMNS} WHERE id=?"))?;
            let mut rows = stmt.query([id])?;
            let r = decode(rows.next()?.ok_or("记录不存在")?)?;
            return Ok(Reply::Loaded(r, action));
        }
        Request::Pins => {
            let mut stmt = db.prepare(&format!(
                "{COLUMNS} WHERE kind=3 AND pinned=1 ORDER BY id DESC LIMIT 3"
            ))?;
            let mut rows = stmt.query([])?;
            let mut pins = vec![];
            while let Some(row) = rows.next()? {
                let mut pin = decode(row)?;
                pin.value = String::new();
                pins.push(pin)
            }
            return Ok(Reply::Pins(pins));
        }
        Request::Query {
            seq,
            group,
            term,
            page,
        } => {
            let filter = match group {
                FILE => "kind=2",
                PHRASE => "kind=3",
                _ => "kind IN (0,1)",
            };
            let term = term.to_lowercase();
            let mut skip = page * PAGE;
            let mut stmt = db.prepare(&format!(
                "{COLUMNS} WHERE {filter} ORDER BY pinned DESC,id DESC LIMIT -1 OFFSET ?"
            ))?;
            let offset = if term.is_empty() {
                std::mem::take(&mut skip)
            } else {
                0
            };
            let mut rows = stmt.query([offset as i64])?;
            let mut list = vec![];
            while let Some(row) = rows.next()? {
                if generation.load(Ordering::Relaxed) != seq {
                    break;
                }
                let mut r = decode(row)?;
                if !term.is_empty()
                    && !r.name.to_lowercase().contains(&term)
                    && !r.value.to_lowercase().contains(&term)
                {
                    continue;
                }
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let preview: String = r
                    .value
                    .chars()
                    .take(120)
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                r.value = preview;
                list.push(r);
                if list.len() > PAGE {
                    break;
                }
            }
            return Ok(Reply::List(seq, list));
        }
    }
    Ok(Reply::Changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_snapshots_and_separate_histories() -> Result<()> {
        let db = Connection::open_in_memory()?;
        initialize(&db)?;
        let sequence = AtomicUsize::new(2);
        let send = |r| run(&db, r, &sequence);
        let body = format!("{}\t\r\n中文 ExtraWord  ", "x".repeat(220));
        let file = r"C:\sample\report.txt";
        for (kind, value) in [(PACKED, body.as_str()), (FILE, file), (PHRASE, "Greeting")] {
            send(Request::Save(Record {
                kind,
                value: value.into(),
                ..Record::default()
            }))?;
            let data: Vec<u8> = db.query_row(
                "SELECT payload FROM items WHERE id=last_insert_rowid()",
                [],
                |r| r.get(0),
            )?;
            assert!(!data.windows(value.len()).any(|w| w == value.as_bytes()));
        }
        let find = |group, term: &str, seq| -> Result<Vec<Record>> {
            let Reply::List(_, rows) = send(Request::Query {
                group,
                term: term.into(),
                seq,
                page: 0,
            })?
            else {
                panic!()
            };
            Ok(rows)
        };
        let hit = find(TEXT, "extraword", 2)?;
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].value.len(), 120);
        assert!(find(TEXT, "", 1)?.is_empty());
        assert!(find(FILE, "extraword", 2)?.is_empty());
        let Reply::Loaded(snapshot, _) = send(Request::Get(hit[0].id, "load".into()))? else {
            panic!()
        };
        assert_eq!(snapshot.value, body);
        send(Request::Toggle(3))?;
        send(Request::Clear(TEXT))?;
        assert!(find(TEXT, "", 2)?.is_empty());
        assert_eq!(find(FILE, "", 2)?[0].value, file);
        send(Request::Clear(FILE))?;
        assert!(find(FILE, "", 2)?.is_empty());
        assert!(find(PHRASE, "", 2)?[0].pinned);
        send(Request::Delete(3))?;
        assert!(find(PHRASE, "", 2)?.is_empty());
        Ok(())
    }
}
