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
    pub value: Arc<String>,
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
        masked: bool,
    },
    Forget,
    Pins,
}
pub enum Reply {
    Changed { pins: bool },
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
            let mut cache = Cache::default();
            for req in requests {
                let response = run(&conn, req, &generation, &mut cache)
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
    pub fn cancel_query(&self) {
        self.seq.fetch_add(1, Ordering::Relaxed);
    }
    pub fn query(
        &self,
        group: i32,
        term: String,
        page: usize,
        masked: bool,
    ) -> std::io::Result<()> {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.request(Request::Query {
            seq,
            group,
            term,
            page,
            masked,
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
        counts TEXT NOT NULL, created TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, preview BLOB
      );
      CREATE INDEX IF NOT EXISTS by_kind ON items(kind,pinned DESC,id DESC);
      CREATE INDEX IF NOT EXISTS by_text ON items(id DESC) WHERE kind IN (0,1);",
    )?;
    // RC1 inserts name their columns explicitly. Keep payload intact in both
    // directions, and do not decrypt or rewrite old rows on upgrade.
    if !db
        .prepare("SELECT * FROM items LIMIT 0")?
        .column_names()
        .contains(&"preview")
    {
        db.execute_batch("ALTER TABLE items ADD COLUMN preview BLOB")?;
    }
    Ok(())
}

// Use the LocalAlloc buffer in place. SQLite copies bound bytes before the
// statement returns. Borrowed plaintext never outlives its DPAPI allocation.
struct Blob(CRYPT_INTEGER_BLOB);
impl Blob {
    fn bytes(&self) -> &[u8] {
        // SAFETY: only a successful protect call with a non-null buffer constructs Blob.
        unsafe { std::slice::from_raw_parts(self.0.pbData, self.0.cbData as usize) }
    }
    fn fields(&self) -> Result<(&str, &str)> {
        std::str::from_utf8(self.bytes())?
            .split_once('\0')
            .ok_or_else(|| "记录不完整".into())
    }
}
impl Drop for Blob {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0.pbData.cast());
        }
    }
}

fn protect(bytes: &[u8], encrypt: bool) -> Result<Blob> {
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
        Ok(Blob(out))
    }
}

fn preview(value: &str) -> String {
    value
        .chars()
        .take(120)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

// Direct-mapped and bounded. Cache at most 512 bytes per immutable history
// item, never an unbounded document. A truncated entry cannot answer a search.
struct Entry {
    id: i32,
    text: String,
    complete: bool,
    matched: Option<bool>,
}
#[derive(Default)]
struct Cache {
    slots: Vec<Option<Entry>>,
    term: String,
}
impl Cache {
    fn clear(&mut self) {
        self.slots.clear();
        self.term = String::new();
    }
    // Paging reuses earlier decisions. A miss is still a miss when the
    // lowercase query is extended. Other edits invalidate that decision.
    fn search(&mut self, term: &str) {
        if term.is_empty() || term == self.term {
            return;
        }
        let extends = term.starts_with(&self.term);
        for item in self.slots.iter_mut().flatten() {
            if !extends || item.matched != Some(false) {
                item.matched = None
            }
        }
        self.term = term.to_owned();
    }
    fn lookup(&mut self, db: &Connection, id: i32, term: &str) -> Result<Option<String>> {
        if self.slots.is_empty() {
            self.slots.resize_with(512, || None);
        }
        let slot = &mut self.slots[id as usize % 512];
        let search = !term.is_empty();
        if let Some(item) = slot.as_mut().filter(|item| item.id == id) {
            if !search {
                return Ok(Some(preview(&item.text)));
            }
            if let Some(hit) = item.matched {
                return Ok(hit.then(|| preview(&item.text)));
            }
            if item.complete {
                let hit = matches_term(&item.text, term);
                item.matched = Some(hit);
                return Ok(hit.then(|| preview(&item.text)));
            }
        }
        let (body, whole) = read(db, id, search)?;
        let value = body.fields()?.1;
        let hit = !search || matches_term(value, term);
        let complete = whole && value.len() <= 512;
        let text = if complete {
            value.to_owned()
        } else {
            preview(value)
        };
        let result = hit.then(|| preview(&text));
        *slot = Some(Entry {
            id,
            text,
            complete,
            matched: search.then_some(hit),
        });
        Ok(result)
    }
}
fn matches_term(value: &str, term: &str) -> bool {
    value.contains(term) || value.to_lowercase().contains(term)
}

fn metadata(row: &rusqlite::Row<'_>) -> Result<Record> {
    let time: String = row.get(6)?;
    let counts: String = row.get(5)?;
    Ok(Record {
        id: row.get(0)?,
        kind: row.get(1)?,
        mode: row.get(2)?,
        pinned: row.get(3)?,
        status: row.get(4)?,
        meta: format!("{time}  {counts}"),
        ..Default::default()
    })
}
const COLUMNS: &str = "SELECT id,kind,mode,pinned,status,counts,strftime('%Y-%m-%d %H:%M',created,'localtime') FROM items";

// Read bodies only after the ordered index scan has selected a row. A cold
// preview for a new large text uses its own short, equally protected blob.
fn read(db: &Connection, id: i32, full: bool) -> Result<(Blob, bool)> {
    let sql = if full {
        "SELECT payload,1 FROM items WHERE id=?"
    } else {
        "SELECT coalesce(preview,payload),preview IS NULL FROM items WHERE id=?"
    };
    let mut stmt = db.prepare_cached(sql)?;
    let mut rows = stmt.query([id])?;
    let row = rows.next()?.ok_or("记录不存在")?;
    Ok((protect(row.get_ref(0)?.as_blob()?, false)?, row.get(1)?))
}

fn run(
    db: &Connection,
    req: Request,
    generation: &AtomicUsize,
    cache: &mut Cache,
) -> Result<Reply> {
    let mut pins = false;
    match req {
        Request::Forget => cache.clear(),
        Request::Save(r) => {
            pins = r.kind == PHRASE;
            let summary = if matches!(r.kind, TEXT | PACKED) && r.value.len() >= 32768 {
                Some(protect(
                    format!("\0{}", preview(&r.value)).as_bytes(),
                    true,
                )?)
            } else {
                None
            };
            let mut raw = Vec::with_capacity(r.name.len() + 1 + r.value.len());
            raw.extend_from_slice(r.name.as_bytes());
            raw.push(0);
            raw.extend_from_slice(r.value.as_bytes());
            drop(r.value);
            let blob = protect(&raw, true)?;
            drop(raw);
            if r.id == 0 {
                db.execute(
                    "INSERT INTO items(kind,payload,mode,pinned,status,counts,preview) VALUES(?,?,?,?,?,?,?)",
                    params![r.kind, blob.bytes(), r.mode,r.pinned,r.status,r.meta,summary.as_ref().map(Blob::bytes)],
                )?;
            } else {
                db.execute(
                    "UPDATE items SET payload=? WHERE id=? AND kind=3",
                    params![blob.bytes(), r.id],
                )?;
            }
        }
        Request::Toggle(id) => {
            pins = true;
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
            pins = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM items WHERE id=? AND kind=3 AND pinned=1)",
                [id],
                |r| r.get(0),
            )?;
            cache.clear();
            db.execute("DELETE FROM items WHERE id=?", [id])?;
        }
        Request::Clear(group) => {
            cache.clear();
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
            let mut r = metadata(rows.next()?.ok_or("记录不存在")?)?;
            if action != "verify" {
                let (body, _) = read(db, id, true)?;
                let (name, value) = body.fields()?;
                r.name = name.into();
                r.value = Arc::new(value.into());
            }
            return Ok(Reply::Loaded(r, action));
        }
        Request::Pins => {
            let mut stmt = db.prepare(&format!(
                "{COLUMNS} WHERE kind=3 AND pinned=1 ORDER BY id DESC LIMIT 3"
            ))?;
            let mut rows = stmt.query([])?;
            let mut pins = vec![];
            while let Some(row) = rows.next()? {
                let mut pin = metadata(row)?;
                let (body, _) = read(db, pin.id, true)?;
                pin.name = body.fields()?.0.into();
                pins.push(pin)
            }
            return Ok(Reply::Pins(pins));
        }
        Request::Query {
            seq,
            group,
            term,
            page,
            masked,
        } => {
            let order = match group {
                FILE => "kind=2 ORDER BY pinned DESC,id DESC",
                PHRASE => "kind=3 ORDER BY pinned DESC,id DESC",
                _ => "kind IN (0,1) ORDER BY id DESC",
            };
            let masked = masked && group != PHRASE;
            let term = term.to_lowercase();
            let search = !term.is_empty();
            let keep = !masked && group != PHRASE && term.len() <= 512;
            if keep {
                cache.search(&term);
            }
            let mut skip = page * PAGE;
            let (limit, offset) = if search {
                (-1, 0)
            } else {
                ((PAGE + 1) as i64, std::mem::take(&mut skip) as i64)
            };
            let mut stmt =
                db.prepare_cached(&format!("{COLUMNS} WHERE {order} LIMIT ? OFFSET ?"))?;
            let mut rows = stmt.query([limit, offset])?;
            let mut list = Vec::with_capacity(PAGE + 1);
            while generation.load(Ordering::Relaxed) == seq {
                let Some(row) = rows.next()? else { break };
                if !search && (masked || list.len() == PAGE) {
                    list.push(metadata(row)?);
                    continue;
                }
                let id: i32 = row.get(0)?;
                let (name, value) = if keep {
                    let Some(text) = cache.lookup(db, id, &term)? else {
                        continue;
                    };
                    (String::new(), text)
                } else {
                    let (body, _) = read(db, id, search)?;
                    let (name, value) = body.fields()?;
                    if search && !matches_term(name, &term) && !matches_term(value, &term) {
                        continue;
                    }
                    if masked {
                        (String::new(), String::new())
                    } else {
                        (name.into(), preview(value))
                    }
                };
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let mut r = metadata(row)?;
                r.name = name;
                r.value = Arc::new(value);
                list.push(r);
                if list.len() > PAGE {
                    break;
                }
            }
            return Ok(Reply::List(seq, list));
        }
    }
    Ok(Reply::Changed { pins })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_snapshots_and_separate_histories() -> Result<()> {
        let db = Connection::open_in_memory()?;
        initialize(&db)?;
        let sequence = AtomicUsize::new(2);
        let cache = std::cell::RefCell::new(Cache::default());
        let send = |r| run(&db, r, &sequence, &mut cache.borrow_mut());
        let body = format!("{}\t\r\n中文 ExtraWord  ", "x".repeat(220));
        let file = r"C:\sample\report.txt";
        for (kind, value) in [(PACKED, body.as_str()), (FILE, file), (PHRASE, "Greeting")] {
            send(Request::Save(Record {
                kind,
                value: Arc::new(value.into()),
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
                masked: false,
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
        assert_eq!(*snapshot.value, body);
        send(Request::Toggle(3))?;
        send(Request::Clear(TEXT))?;
        assert!(find(TEXT, "", 2)?.is_empty());
        assert_eq!(*find(FILE, "", 2)?[0].value, file);
        send(Request::Clear(FILE))?;
        assert!(find(FILE, "", 2)?.is_empty());
        assert!(find(PHRASE, "", 2)?[0].pinned);
        send(Request::Delete(3))?;
        assert!(find(PHRASE, "", 2)?.is_empty());
        Ok(())
    }
    #[test]
    fn upgrade_and_search_beyond_preview() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, kind INTEGER NOT NULL,
            payload BLOB NOT NULL, mode INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL, counts TEXT NOT NULL, created TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)"
        )?;
        let old = protect(b"\0old snapshot", true)?;
        db.execute(
            "INSERT INTO items(kind,payload,mode,status,counts) VALUES(0,?,1,'','')",
            [old.bytes()],
        )?;
        initialize(&db)?;
        initialize(&db)?;
        let seq = AtomicUsize::new(1);
        let mut cache = Cache::default();
        let original = format!("{}\tNeedle\r\n结束", "中文🙂".repeat(5000));
        run(
            &db,
            Request::Save(Record {
                kind: PACKED,
                value: Arc::new(original.clone()),
                ..Default::default()
            }),
            &seq,
            &mut cache,
        )?;
        let summary: Vec<u8> =
            db.query_row("SELECT preview FROM items WHERE id=2", [], |r| r.get(0))?;
        assert!(summary.len() < 2048);
        assert!(
            !summary
                .windows("中文🙂".len())
                .any(|s| s == "中文🙂".as_bytes())
        );
        let query = |term: &str| Request::Query {
            seq: 1,
            group: TEXT,
            term: term.into(),
            page: 0,
            masked: false,
        };
        for (term, ids) in [
            ("", vec![2, 1]),
            ("nEed", vec![2]),
            ("needle", vec![2]),
            ("needle!", vec![]),
            ("nEEdle", vec![2]),
            ("结束", vec![2]),
            ("OLD", vec![1]),
        ] {
            let Reply::List(_, rows) = run(&db, query(term), &seq, &mut cache)? else {
                panic!()
            };
            assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), ids);
            if term.is_empty() {
                assert_eq!(rows[0].value.chars().count(), 120);
            }
        }
        let Reply::Loaded(record, _) = run(&db, Request::Get(2, "load".into()), &seq, &mut cache)?
        else {
            panic!()
        };
        assert_eq!(*record.value, original);
        let first: Vec<u8> =
            db.query_row("SELECT payload FROM items WHERE id=1", [], |r| r.get(0))?;
        assert_eq!(first, old.bytes());
        run(&db, Request::Delete(2), &seq, &mut cache)?;
        assert!(cache.slots.is_empty());
        Ok(())
    }

    #[test]
    fn hidden_page_and_verify_need_only_metadata() -> Result<()> {
        let db = Connection::open_in_memory()?;
        initialize(&db)?;
        db.execute_batch("WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<32)
            INSERT INTO items(kind,payload,mode,status,counts) SELECT n%2,X'00',0,'待核对','1/1' FROM seq")?;
        let seq = AtomicUsize::new(1);
        let mut cache = Cache::default();
        for (page, ids) in [(0, (2..=32).rev().collect::<Vec<_>>()), (1, vec![2, 1])] {
            let req = Request::Query {
                seq: 1,
                group: TEXT,
                term: String::new(),
                page,
                masked: true,
            };
            let Reply::List(_, rows) = run(&db, req, &seq, &mut cache)? else {
                panic!()
            };
            assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), ids);
            assert!(rows.iter().all(|r| r.value.is_empty()));
        }
        let Reply::Loaded(r, _) = run(&db, Request::Get(1, "verify".into()), &seq, &mut cache)?
        else {
            panic!()
        };
        assert_eq!(r.status, "待核对");
        assert!(r.value.is_empty() && cache.slots.is_empty());
        Ok(())
    }
}
