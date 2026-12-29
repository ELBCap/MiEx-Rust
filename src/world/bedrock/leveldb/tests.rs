use super::table::{DEFLATE, UNCOMPRESSED, ZLIB};
use super::writer::{Change, DatabaseWriter};
use super::*;

fn test_folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-worlds").join(name);
    if folder.is_dir() {
        std::fs::remove_dir_all(&folder).expect("can delete the last test");
    }
    folder
}

fn put(key: &str, value: &str) -> Change {
    (key.into(), Some(value.into()))
}

fn delete(key: &str) -> Change {
    (key.into(), None)
}

fn text(db: &Database, key: &str) -> Option<String> {
    let value = db.get(key.as_bytes()).expect("readable");
    value.map(|v| String::from_utf8_lossy(&v).into_owned())
}

/// 100 keys in every kind of table, some of them changed or deleted later.
fn write_database(name: &str) -> PathBuf {
    let folder = test_folder(name);
    let mut writer = DatabaseWriter::new(&folder);
    let numbered = |i: i32, value: &str| put(&format!("key{i:03}"), &format!("{value}{i}"));
    let obsolete = writer.add_table(vec![put("obsolete", "x")], UNCOMPRESSED);
    writer.add_table((0..100).map(|i| numbered(i, "old")).collect(), DEFLATE);
    writer.add_table((0..100).step_by(2).map(|i| numbered(i, "new")).collect(), ZLIB);
    writer.add_table(vec![delete("key010"), put("other", "y")], UNCOMPRESSED);
    writer.remove_table(obsolete);
    writer.finish(vec![put("key011", "log"), delete("key012"), put("key010", "back"), put("recent", "z")]);
    folder
}

#[test]
fn the_latest_version_counts() {
    let folder = write_database("latest");
    let db = Database::open(&folder).expect("valid");
    let expected = [
        ("key000", Some("new0")),
        ("key001", Some("old1")),
        ("key010", Some("back")),
        ("key011", Some("log")),
        ("key012", None),
        ("key099", Some("old99")),
        ("key100", None),
        ("obsolete", None),
        ("recent", Some("z")),
    ];
    for (key, value) in expected {
        assert_eq!(text(&db, key).as_deref(), value, "{key}");
    }
    let keys: Vec<_> = db.scan(b"key01", |k| k != b"key015").expect("valid").into_iter().map(|(k, _)| k).collect();
    assert_eq!(keys.len(), 8);
    assert_eq!((&keys[0][..], &keys[7][..]), (&b"key010"[..], &b"key019"[..]));
    let all = db.collect_keys(|key| key.starts_with(b"key").then(|| key.to_vec()));
    assert_eq!(all.len(), 99);
}

#[test]
fn works_without_a_manifest() {
    let folder = write_database("damaged");
    std::fs::remove_file(folder.join("CURRENT")).expect("exists");
    let db = Database::open(&folder).expect("the tables are enough");
    assert_eq!(text(&db, "key000").as_deref(), Some("new0"));
    assert_eq!(text(&db, "key010").as_deref(), Some("back"));
}

#[test]
fn damaged_tables_are_errors() {
    let folder = test_folder("broken");
    let mut writer = DatabaseWriter::new(&folder);
    let number = writer.add_table((0..50).map(|i| put(&format!("{i:03}"), "abc")).collect(), DEFLATE);
    writer.finish(Vec::new());
    let file = folder.join(format!("{number:06}.ldb"));
    let mut data = std::fs::read(&file).expect("exists");
    data[..40].fill(0xFF);
    std::fs::write(&file, &data).expect("can write");
    let db = Database::open(&folder).expect("the manifest is valid");
    assert!(db.get(b"000").is_err());
    data.truncate(30);
    std::fs::write(&file, &data).expect("can write");
    let db = Database::open(&folder).expect("the manifest is valid");
    assert!(db.get(b"000").is_err());
    assert_eq!(db.collect_keys(|k| Some(k.to_vec())), Vec::<Vec<u8>>::new());
}
