//! Alpha profile tests on disposable fixture installations (#326).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::*;

const MODINFO: &str = r#"{"name": "PD2RLeague", "savepath": "PD2RLeague/"}"#;
const LOADER: &str = "1.4.0-beta";

fn fixture() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/catalog/valid/release-manifest.json");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn write(root: &Path, rel: &str, bytes: &[u8]) {
    let path = at(root, rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn file(rel: &str, bytes: &[u8], ownership: &str) -> Value {
    let sha: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    json!({"path": rel, "size": bytes.len(), "sha256": sha, "ownership": ownership})
}

/// A manifest for `folder` listing `files` (path, bytes, ownership).
fn manifest(folder: &str, saves: &str, files: &[(&str, &[u8], &str)]) -> ReleaseManifest {
    let mut m = fixture();
    m["install_root"] = json!(format!("mods/{folder}"));
    m["files"] = files.iter().map(|(p, b, o)| file(p, b, o)).collect();
    m["empty_dirs"] = json!([]);
    m["archive"]["file_count"] = json!(files.len());
    m["archive"]["total_size"] = json!(files.iter().map(|f| f.1.len()).sum::<usize>());
    let c = m["compatibility"].as_object_mut().unwrap();
    c.remove("loader_versions");
    c.remove("loader_builds");
    c.insert("loader_series".into(), json!(["1.4"]));
    c.insert("required_settings".into(), json!([]));
    m["saves"]["folder"] = json!(saves);
    m["saves"]["loader_save_format"] = Value::Null;
    ReleaseManifest::parse(&serde_json::to_vec(&m).unwrap()).unwrap()
}

fn alpha_files(modinfo: &'static str) -> Vec<(&'static str, &'static [u8], &'static str)> {
    vec![
        ("PD2RLeague.mpq/modinfo.json", modinfo.as_bytes(), "managed"),
        (
            "PD2RLeague.mpq/data/global/excel/armor.txt",
            b"armor",
            "managed",
        ),
        ("d2rloader/plugins/pd2r-core.dll", b"core plugin", "managed"),
        ("d2rloader/patches/fix.json", b"{}", "managed"),
        (
            "d2rloader/config/d2rloader.toml",
            b"[d2rcore.stash]\n",
            "shipped_default",
        ),
    ]
}

/// A disposable D2R root holding Alpha and an untouched Standard with a player plugin.
struct Install {
    _dir: tempfile::TempDir,
    root: PathBuf,
    alpha: ReleaseManifest,
    standard: ReleaseManifest,
}

fn install_with(modinfo: &'static str) -> Install {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let files = alpha_files(modinfo);
    for (rel, bytes, _) in &files {
        write(&root, &format!("mods/{ALPHA_FOLDER}/{rel}"), bytes);
    }
    let std_files: Vec<(&str, &[u8], &str)> = vec![
        (
            "PD2Resurrected.mpq/modinfo.json",
            br#"{"savepath": "PD2Resurrected/"}"#,
            "managed",
        ),
        (
            "d2rloader/plugins/pd2r-core.dll",
            b"standard plugin",
            "managed",
        ),
    ];
    for (rel, bytes, _) in &std_files {
        write(&root, &format!("mods/{STANDARD_FOLDER}/{rel}"), bytes);
    }
    // ADR 0004: a player plugin in Standard's own folder stays allowed there.
    write(
        &root,
        "mods/PD2Resurrected/d2rloader/plugins/player.dll",
        b"optional",
    );
    Install {
        alpha: manifest(ALPHA_FOLDER, ALPHA_FOLDER, &files),
        standard: manifest(STANDARD_FOLDER, STANDARD_FOLDER, &std_files),
        _dir: dir,
        root,
    }
}

fn install() -> Install {
    install_with(MODINFO)
}

impl Install {
    fn preflight(&self) -> Result<AlphaProfile, Refusal> {
        preflight(&self.root, &self.alpha, Some(&self.standard), LOADER)
    }
    fn config(&self, text: &str) {
        write(
            &self.root,
            "d2rloader/config/d2rloader.toml",
            text.as_bytes(),
        );
    }
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn go(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                go(&p, out);
            } else {
                out.insert(p.clone(), fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    go(root, &mut out);
    out
}

#[test]
fn ready_alpha_launches_only_its_own_mod_folder_and_writes_nothing() {
    let i = install();
    i.config("[d2rloader]\ndefault_mod = \"PD2Resurrected\"\nlaunch_arguments = \"-w\"\n");
    let before = snapshot(&i.root);
    let p = i.preflight().unwrap();
    assert_eq!(p.args, ["-mod", "PD2RLeague"]);
    assert_eq!(p.save_folder, "PD2RLeague");
    assert_eq!(p.root, i.root.join("mods").join("PD2RLeague"));
    assert_eq!(snapshot(&i.root), before, "preflight is read-only");
}

#[test]
fn missing_global_config_means_loader_defaults() {
    install().preflight().unwrap();
}

#[test]
fn global_plugins_or_patches_refuse_alpha() {
    let i = install();
    write(&i.root, "d2rloader/plugins/overlay.DLL", b"x");
    write(&i.root, "d2rloader/patches/tweak.json", b"{}");
    assert_eq!(
        i.preflight(),
        Err(Refusal::GlobalExtensions(vec![
            "d2rloader/plugins/overlay.DLL".into(),
            "d2rloader/patches/tweak.json".into()
        ]))
    );
    // The loader's own switch keeps them out.
    i.config("[d2rloader.advanced]\nallow_global_extensions = false\n");
    i.preflight().unwrap();
}

#[test]
fn files_the_loader_never_loads_do_not_refuse_alpha() {
    let i = install();
    write(&i.root, "d2rloader/plugins/readme.txt", b"x");
    write(&i.root, "d2rloader/plugins/old/plugin.dll", b"x");
    write(&i.root, "d2rloader/patches/notes.json.bak", b"x");
    write(
        &i.root,
        "mods/PD2RLeague/d2rloader/plugins/disabled/old.dll",
        b"x",
    );
    i.preflight().unwrap();
}

#[test]
fn debug_tools_refuse_alpha() {
    let i = install();
    i.config("[d2rloader.developer]\nenable_console = true\n");
    assert_eq!(
        i.preflight(),
        Err(Refusal::DebugEnabled("enable_console".into()))
    );
    i.config("[d2rloader]\nlaunch_arguments = \"-w -DEBUG_MODE\"\n");
    assert_eq!(
        i.preflight(),
        Err(Refusal::DebugEnabled("launch_arguments".into()))
    );
    i.config("[d2rloader.developer]\nenable_console = false # off\n");
    i.preflight().unwrap();
}

#[test]
fn unchecked_mod_extensions_refuse_alpha() {
    let i = install();
    let unchecked = |k: &str| Err(Refusal::ModExtensionsUnchecked(k.into()));
    i.config("[d2rloader.advanced]\ntrusted_mods = [\"PD2Resurrected\", \"pd2rleague\"]\n");
    assert_eq!(i.preflight(), unchecked("trusted_mods"));
    i.config("[d2rloader.advanced]\ntrusted_mods = [\n  \"PD2Resurrected\",\n]\n");
    assert_eq!(i.preflight(), unchecked("trusted_mods"));
    i.config("[d2rloader.advanced]\nallow_mod_extensions = false\n");
    assert_eq!(i.preflight(), unchecked("allow_mod_extensions"));
    // Trusting Standard is Standard's business.
    i.config("[d2rloader.advanced]\ntrusted_mods = [\"PD2Resurrected\"]\n");
    i.preflight().unwrap();
}

#[test]
fn only_release_plugins_and_patches_load_with_alpha() {
    let i = install();
    write(
        &i.root,
        "mods/PD2RLeague/d2rloader/plugins/player.dll",
        b"x",
    );
    assert_eq!(
        i.preflight(),
        Err(Refusal::UnapprovedFile(
            "d2rloader/plugins/player.dll".into()
        ))
    );

    let i = install();
    write(
        &i.root,
        "mods/PD2RLeague/d2rloader/plugins/pd2r-core.dll",
        b"tampered!!!",
    );
    assert_eq!(
        i.preflight(),
        Err(Refusal::MissingFile(
            "d2rloader/plugins/pd2r-core.dll".into()
        ))
    );

    let i = install();
    fs::remove_file(at(&i.root, "mods/PD2RLeague/d2rloader/patches/fix.json")).unwrap();
    assert_eq!(
        i.preflight(),
        Err(Refusal::MissingFile("d2rloader/patches/fix.json".into()))
    );
}

#[test]
fn unlisted_data_files_refuse_alpha() {
    let i = install();
    write(
        &i.root,
        "mods/PD2RLeague/PD2RLeague.mpq/data/global/excel/runes.txt",
        b"x",
    );
    assert_eq!(
        i.preflight(),
        Err(Refusal::UnapprovedFile(
            "PD2RLeague.mpq/data/global/excel/runes.txt".into()
        ))
    );
}

#[test]
fn modinfo_must_keep_saves_in_the_alpha_folder() {
    let i = install_with(r#"{"name": "PD2RLeague", "savepath": "PD2Resurrected/"}"#);
    assert!(matches!(i.preflight(), Err(Refusal::NotAlphaRelease(_))));
    let i = install();
    write(
        &i.root,
        "mods/PD2RLeague/PD2RLeague.mpq/modinfo.json",
        br#"{"savepath": "PD2Resurrected/"}"#,
    );
    assert_eq!(
        i.preflight(),
        Err(Refusal::MissingFile("PD2RLeague.mpq/modinfo.json".into()))
    );
}

#[test]
fn loader_outside_the_verified_series_refuses_alpha() {
    let i = install();
    for v in ["1.3.1-beta", "1.5.0", "1.40.0", "1.4"] {
        assert_eq!(
            preflight(&i.root, &i.alpha, Some(&i.standard), v),
            Err(Refusal::LoaderUnsupported(v.into())),
            "{v}"
        );
    }
    preflight(&i.root, &i.alpha, Some(&i.standard), "1.4.12").unwrap();
}

#[test]
fn release_must_be_an_isolated_alpha_release() {
    let files = alpha_files(MODINFO);
    let i = install();
    let not_alpha =
        |r: Result<(), Refusal>| assert!(matches!(r, Err(Refusal::NotAlphaRelease(_))), "{r:?}");

    let standard_folder = manifest(STANDARD_FOLDER, ALPHA_FOLDER, &files);
    not_alpha(check_release(&standard_folder, None));
    let shared_saves = manifest(ALPHA_FOLDER, STANDARD_FOLDER, &files);
    not_alpha(check_release(&shared_saves, None));
    let standard_in_alpha_saves = manifest(STANDARD_FOLDER, "pd2rleague", &files);
    not_alpha(check_release(&i.alpha, Some(&standard_in_alpha_saves)));

    let mut editable = files.clone();
    editable[2].2 = "shipped_default";
    not_alpha(check_release(
        &manifest(ALPHA_FOLDER, ALPHA_FOLDER, &editable),
        None,
    ));
    let no_modinfo = manifest(ALPHA_FOLDER, ALPHA_FOLDER, &files[1..]);
    not_alpha(check_release(&no_modinfo, None));

    check_release(&i.alpha, Some(&i.standard)).unwrap();
    check_release(&i.alpha, None).unwrap();
}
