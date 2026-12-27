//! A running Workbench must answer from the files that are on disk now.
//!
//! The oracle is a second server started after the change: it has no caches, so
//! every response of the long-running server must equal the fresh one's.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const ROUTES: &[&str] = &[
    "/api/workspace",
    "/api/workbench/note-list?language=da",
    "/api/workbench/note-pivot?language=da",
    "/api/workbench/note-pivot?language=fr",
    "/api/workbench/metadata?language=da",
    "/api/workbench/note-list?language=nope",
    "/api/workbench/note-list?language=da&target=nope",
    "/api/workbench/note-list?language=da&overlay=nope",
    "/api/media/flags/fi.png",
    "/api/media/flags/se.png",
];

const PIVOT: &str = "/api/workbench/note-pivot?language=da";

struct Server {
    child: Child,
    base_url: String,
    _stdout: BufReader<ChildStdout>,
}

impl Server {
    fn start(workspace: &Workspace) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_brainbrew"))
            .args(["workbench", "serve", "--port", "0", "--no-open"])
            .arg("--manifest")
            .arg(workspace.manifest())
            .env("BRAINBREW_CACHE_DIR", workspace.top.join("cache"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let base_url = line
            .strip_prefix("Workbench listening at ")
            .unwrap_or_else(|| panic!("server did not start: {line:?}"))
            .trim()
            .to_owned();
        Self {
            child,
            base_url,
            _stdout: stdout,
        }
    }

    fn get(&self, route: &str) -> (u16, String) {
        read_response(ureq::get(&format!("{}{route}", self.base_url)).call())
    }

    #[cfg(target_os = "linux")]
    fn post(&self, route: &str, body: &serde_json::Value) -> (u16, String) {
        read_response(
            ureq::post(&format!("{}{route}", self.base_url))
                .set("content-type", "application/json")
                .send_string(&body.to_string()),
        )
    }

    fn responses(&self) -> Vec<(&'static str, (u16, String))> {
        ROUTES
            .iter()
            .map(|route| (*route, self.get(route)))
            .collect()
    }

    /// Bytes this server process has read so far, over files and sockets.
    #[cfg(target_os = "linux")]
    fn bytes_read(&self) -> u64 {
        fs::read_to_string(format!("/proc/{}/io", self.child.id()))
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .unwrap()
            .parse()
            .unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_response(result: Result<ureq::Response, ureq::Error>) -> (u16, String) {
    match result {
        Ok(response) => (response.status(), response.into_string().unwrap()),
        Err(ureq::Error::Status(status, response)) => (status, response.into_string().unwrap()),
        Err(error) => panic!("request failed: {error}"),
    }
}

struct Workspace {
    /// Canonical scratch directory holding the workspace and its neighbours.
    top: PathBuf,
    root: PathBuf,
}

impl Workspace {
    fn new(name: &str) -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let top = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("freshness-{name}-{unique}"));
        fs::create_dir_all(top.join("workspace")).unwrap();
        let top = fs::canonicalize(top).unwrap();
        let workspace = Self {
            root: top.join("workspace"),
            top,
        };
        workspace.write("brainbrew.yaml", MANIFEST);
        workspace.write("deck.yaml", DECK);
        workspace.write("da.yaml", &overlay("da", "Finlandia"));
        workspace.write("text/description.md", "First description\n");
        workspace.write("shared/text/style.css", ".card { color: red; }\n");
        workspace.write("media/flags/fi.png", "fi");
        workspace.write("media/flags/se.png", "se");
        workspace
    }

    fn manifest(&self) -> PathBuf {
        self.path("brainbrew.yaml")
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn replace(&self, relative: &str, from: &str, to: &str) {
        let before = fs::read_to_string(self.path(relative)).unwrap();
        let after = before.replace(from, to);
        assert_ne!(before, after, "{relative} does not contain {from:?}");
        fs::write(self.path(relative), after).unwrap();
    }
}

/// One long-running server whose caches are warm before every change.
struct Session {
    workspace: Workspace,
    server: Server,
    last: Vec<(&'static str, (u16, String))>,
}

impl Session {
    fn new(workspace: Workspace) -> Self {
        let server = Server::start(&workspace);
        server.responses();
        let last = server.responses();
        Self {
            workspace,
            server,
            last,
        }
    }

    /// The change is visible at once and equals what a fresh server answers.
    fn sees(&mut self, change: &str, expected: &str) {
        let first = self.server.get(PIVOT);
        assert!(
            first.1.contains(expected),
            "{change}: the next request lacks {expected:?}: {}",
            first.1
        );
        let warm = self.server.responses();
        assert_ne!(warm, self.last, "{change}: nothing changed");
        self.matches_fresh_server(change, &warm);
        self.last = warm;
    }

    fn matches_fresh_server(&self, change: &str, warm: &[(&'static str, (u16, String))]) {
        let fresh = Server::start(&self.workspace).responses();
        for ((route, warm), (_, fresh)) in warm.iter().zip(&fresh) {
            assert_eq!(warm, fresh, "{change}: {route} differs from a fresh server");
        }
    }

    /// The change breaks the workspace: every request reports it, every time.
    fn breaks(&self, change: &str, expected: &str) {
        for attempt in 0..3 {
            for route in ["/api/workspace", PIVOT, "/api/media/flags/fi.png"] {
                let (status, body) = self.server.get(route);
                assert_eq!(status, 500, "{change} (attempt {attempt}) {route}: {body}");
                assert!(
                    body.contains(expected),
                    "{change} (attempt {attempt}) {route}: {body}"
                );
            }
        }
    }

    /// The workspace is back to the state of the last successful step.
    fn recovers(&self, change: &str) {
        let warm = self.server.responses();
        for ((route, warm), (_, last)) in warm.iter().zip(&self.last) {
            assert_eq!(warm, last, "{change}: {route}");
        }
        self.matches_fresh_server(change, &warm);
    }
}

#[test]
fn edits_that_keep_size_and_mtime_are_seen_by_the_next_request() {
    let mut session = Session::new(Workspace::new("edits"));

    session.workspace.write("da.yaml", &overlay("da", "Suomi"));
    session.sees("overlay edit", "Suomi");

    session.workspace.write("da.yaml", &overlay("da", "SUOMI"));
    session.sees("same-size overlay edit", "SUOMI");

    let path = session.workspace.path("text/description.md");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    session
        .workspace
        .write("text/description.md", "Later description\n");
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    let (_, metadata) = session.server.get("/api/workbench/metadata?language=da");
    assert!(metadata.contains("Later description"), "{metadata}");
    session.sees("same-size include edit with restored mtime", "");

    let replacement = session.workspace.top.join("replacement.yaml");
    fs::write(&replacement, overlay("da", "Renamed")).unwrap();
    fs::rename(&replacement, session.workspace.path("da.yaml")).unwrap();
    session.sees("atomic rename over the overlay", "Renamed");

    session
        .workspace
        .replace("deck.yaml", "Helsinki", "Capital!");
    session.sees("base deck edit", "Capital!");

    session.workspace.replace(
        "deck.yaml",
        "media:\n",
        "media:\n  media.se:\n    path: flags/se.png\n    sha256: ''\n",
    );
    session.sees("media declaration", "");
    assert_eq!(session.server.get("/api/media/flags/se.png").0, 200);
}

#[test]
fn deleted_and_malformed_files_fail_every_request_until_restored() {
    let session = Session::new(Workspace::new("broken"));
    for (file, broken) in [
        ("da.yaml", "translations: ["),
        ("deck.yaml", "deck: ["),
        ("brainbrew.yaml", "base: ["),
    ] {
        let path = session.workspace.path(file);
        let original = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        session.breaks(&format!("deleted {file}"), file);
        fs::write(&path, &original).unwrap();
        session.recovers(&format!("restored {file}"));
        fs::write(&path, broken).unwrap();
        session.breaks(&format!("malformed {file}"), file);
        fs::write(&path, &original).unwrap();
        session.recovers(&format!("repaired {file}"));
    }
    for (file, reported) in [
        ("text/description.md", "text/description.md"),
        ("shared/text/style.css", "text/style.css"),
    ] {
        let path = session.workspace.path(file);
        let original = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        session.breaks(&format!("deleted include {file}"), reported);
        fs::write(&path, &original).unwrap();
        session.recovers(&format!("restored include {file}"));
    }
}

#[test]
fn added_and_removed_includes_are_tracked() {
    let mut session = Session::new(Workspace::new("includes"));

    session.workspace.write("text/capital.txt", "Included one");
    session.workspace.replace(
        "deck.yaml",
        "field.capital: Helsinki",
        "field.capital: !include text/capital.txt",
    );
    session.sees("added include", "Included one");

    session.workspace.write("text/capital.txt", "Included two");
    session.sees("edit of the added include", "Included two");

    session.workspace.replace(
        "deck.yaml",
        "field.capital: !include text/capital.txt",
        "field.capital: Inline again",
    );
    fs::remove_file(session.workspace.path("text/capital.txt")).unwrap();
    session.sees("removed include", "Inline again");
}

#[test]
fn manifest_edits_add_overlays_targets_and_languages() {
    let mut session = Session::new(Workspace::new("manifest"));
    assert_eq!(session.server.get(ROUTES[3]).0, 404);

    session
        .workspace
        .write("fr.yaml", &overlay("fr", "Finlande"));
    session.workspace.replace(
        "brainbrew.yaml",
        "targets:\n  da-standard:",
        "  overlay.translation.fr:\n    file: fr.yaml\n    kind: translation\ntargets:\n  fr-standard:\n    overlays:\n      - overlay.translation.fr\n  da-standard:",
    );
    session.sees("added overlay and target", "");

    session.workspace.replace(
        "brainbrew.yaml",
        "languages:\n",
        "languages:\n  fr:\n    display_name: French\n    translation_overlays:\n      base: overlay.translation.fr\n    primary_target: standard\n    targets:\n      standard: fr-standard\n",
    );
    session.sees("added language", "French");
    assert!(session.server.get(ROUTES[3]).1.contains("Finlande"));

    session
        .workspace
        .write("fr.yaml", &overlay("fr", "FINLANDE"));
    session.sees("edit of the added overlay", "");
    assert!(session.server.get(ROUTES[3]).1.contains("FINLANDE"));

    // A label that names an overlay outside its target is a plan error, and an
    // unknown label is still reported before it.
    session.workspace.replace(
        "brainbrew.yaml",
        "      base: overlay.translation.fr",
        "      base: overlay.translation.da",
    );
    session.sees("mismatched overlay label", "");
    let (status, body) = session.server.get(ROUTES[3]);
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("does not include translation overlay"));
    let (status, body) = session
        .server
        .get("/api/workbench/note-pivot?language=fr&target=nope");
    assert_eq!(status, 404, "{body}");
}

#[test]
fn a_new_file_that_shadows_an_include_root_match_is_used() {
    let mut session = Session::new(Workspace::new("shadow"));
    assert!(session.server.get(PIVOT).1.contains("color: red"));

    session
        .workspace
        .write("text/style.css", ".card { color: blue; }\n");
    session.sees("shadowing file", "color: blue");

    fs::remove_file(session.workspace.path("text/style.css")).unwrap();
    session.sees("removed shadowing file", "color: red");

    // The searched directory itself appears where nothing existed before.
    session.workspace.write("early/text/style.css", "");
    fs::remove_file(session.workspace.path("early/text/style.css")).unwrap();
    session
        .workspace
        .replace("brainbrew.yaml", "  - shared", "  - early\n  - shared");
    session.sees("added include root", "color: red");
    session
        .workspace
        .write("early/text/style.css", ".card { color: green; }\n");
    session.sees("file in an earlier include root", "color: green");
}

#[cfg(unix)]
#[test]
fn symlink_retargets_are_followed_and_reauthorized() {
    use std::os::unix::fs::symlink;

    let workspace = Workspace::new("symlinks");
    workspace.write("v1/da.yaml", &overlay("da", "Version one"));
    workspace.write("v2/da.yaml", &overlay("da", "Version two"));
    workspace.write("v1/shared/text/style.css", ".card { color: one; }\n");
    workspace.write("v2/shared/text/style.css", ".card { color: two; }\n");
    fs::remove_dir_all(workspace.path("shared")).unwrap();
    symlink("v1/shared", workspace.path("shared")).unwrap();
    let link = workspace.path("da.yaml");
    let relink = |target: &Path| {
        fs::remove_file(&link).unwrap();
        symlink(target, &link).unwrap();
    };
    relink(Path::new("v1/da.yaml"));
    let outside = workspace.top.join("outside.yaml");
    fs::write(&outside, overlay("da", "Version one")).unwrap();
    let mut session = Session::new(workspace);
    assert!(session.server.get(PIVOT).1.contains("Version one"));

    relink(Path::new("v2/da.yaml"));
    session.sees("retargeted overlay link", "Version two");

    // Escaping is refused even when the bytes equal an authorized file's.
    relink(&outside);
    session.breaks(
        "overlay link out of the package",
        "escapes the selected root",
    );
    relink(Path::new("v2/da.yaml"));
    session.recovers("overlay link back inside the package");

    let shared = session.workspace.path("shared");
    fs::remove_file(&shared).unwrap();
    symlink("v2/shared", &shared).unwrap();
    session.sees("retargeted include root", "color: two");

    let include = session.workspace.path("text/description.md");
    let secret = session.workspace.top.join("secret.md");
    fs::copy(&include, &secret).unwrap();
    fs::remove_file(&include).unwrap();
    symlink(&secret, &include).unwrap();
    session.breaks(
        "include link out of the package",
        "escapes the selected root",
    );
    fs::remove_file(&include).unwrap();
    fs::copy(&secret, &include).unwrap();
    session.recovers("include restored inside the package");
}

#[test]
fn a_lockfile_is_noticed_verified_and_forgotten() {
    let mut session = Session::new(Workspace::new("lock"));
    let lock = session.workspace.path("brainbrew.lock");
    let dependency = session.workspace.top.join("dependency");
    fs::create_dir_all(&dependency).unwrap();
    fs::write(dependency.join("deck.yaml"), DEPENDENCY_DECK).unwrap();
    let dependency_manifest = "package:\n  id: example.dependency\n  version: 1.0.0\nbase: deck.yaml\noverlays: {}\ntargets:\n  base:\n    overlays: []\n";
    fs::write(dependency.join("brainbrew.yaml"), dependency_manifest).unwrap();
    let update_lock = |workspace: &Workspace| {
        let output = Command::new(env!("CARGO_BIN_EXE_brainbrew"))
            .args(["lock", "update", "--package", "example.dependency"])
            .arg("--lock")
            .arg(&lock)
            .arg("--path")
            .arg(&dependency)
            .env("BRAINBREW_CACHE_DIR", workspace.top.join("cache"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    fs::write(&lock, "packages: [").unwrap();
    session.breaks("malformed new lockfile", "brainbrew.lock");
    fs::remove_file(&lock).unwrap();
    session.recovers("removed lockfile");

    update_lock(&session.workspace);
    session.sees("valid new lockfile", "");
    assert!(
        session
            .server
            .get("/api/workspace")
            .1
            .contains("example.dependency")
    );

    fs::write(
        dependency.join("brainbrew.yaml"),
        dependency_manifest.replace("  base:\n", "  renamed:\n"),
    )
    .unwrap();
    session.recovers("unlocked dependency edit keeps the locked copy");
    update_lock(&session.workspace);
    session.sees("relocked dependency manifest", "");

    // The locked copy is verified again on every request.
    let cached = find_file(&session.workspace.top.join("cache"), "renamed:");
    let original = fs::read(&cached).unwrap();
    replace_read_only_file(&cached, b"tampered: true\n");
    session.breaks("tampered locked manifest", "nar_hash mismatch");
    replace_read_only_file(&cached, &original);
    session.recovers("repaired locked manifest");

    fs::remove_file(&lock).unwrap();
    session.sees("deleted lockfile", "");
    assert!(
        !session
            .server
            .get("/api/workspace")
            .1
            .contains("example.dependency")
    );
}

#[test]
fn edits_racing_with_requests_never_leave_a_stale_answer_behind() {
    let mut session = Session::new(Workspace::new("race"));
    for round in 0..6 {
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..6 {
                        // A request may meet a half-written file; it must only
                        // never poison the answers that follow.
                        session.server.get(PIVOT);
                    }
                });
            }
            scope.spawn(|| {
                for step in 0..12 {
                    let name = format!("Round {round} step {step}");
                    session.workspace.write("da.yaml", &overlay("da", &name));
                    let include = format!("text/capital-{round}-{step}.txt");
                    session.workspace.write(&include, "draft");
                    session.workspace.write(
                        "deck.yaml",
                        &DECK.replace(
                            "field.capital: Helsinki",
                            &format!("field.capital: !include {include}"),
                        ),
                    );
                    session.workspace.write(&include, &format!("City {name}"));
                }
            });
        });
        session.sees("last racing edit", &format!("City Round {round} step 11"));
        // An include discovered during the race is still tracked afterwards.
        session
            .workspace
            .write(&format!("text/capital-{round}-11.txt"), "Settled");
        session.sees("edit after the race", "Settled");
    }
}

/// Warm requests hash each source once; they do not decode the workspace again.
#[cfg(target_os = "linux")]
#[test]
fn warm_requests_read_each_source_about_once() {
    let workspace = Workspace::new("reads");
    let padding = "Padding that makes sources dominate everything else read.\n".repeat(8_000);
    workspace.write("text/description.md", &padding);
    let source_bytes = padding.len() as u64;
    let server = Server::start(&workspace);
    server.responses();

    let cost = |request: &dyn Fn() -> (u16, String)| {
        let before = server.bytes_read();
        let (status, body) = request();
        assert_eq!(status, 200, "{body}");
        (server.bytes_read() - before) as f64 / source_bytes as f64
    };
    for route in [
        "/api/workbench/note-list?language=da",
        PIVOT,
        "/api/media/flags/fi.png",
    ] {
        let reads = cost(&|| server.get(route));
        assert!(reads < 1.5, "{route} read the sources {reads:.1} times");
    }
    // Workspace fingerprints hash every source themselves.
    let reads = cost(&|| server.get("/api/workspace"));
    assert!(
        reads < 2.5,
        "/api/workspace read the sources {reads:.1} times"
    );

    let edit = |value: &str| {
        serde_json::json!({
            "path": "notes.note.finland.fields.field.country",
            "source": "Finland",
            "value": value,
        })
    };
    let preview = |count: usize| {
        let edits = (0..count)
            .map(|index| edit(&format!("Finland {index}")))
            .collect::<Vec<_>>();
        let body = serde_json::json!({"language": "da", "edits": edits});
        cost(&|| server.post("/api/workbench/apply-preview", &body))
    };
    let (one, forty) = (preview(1), preview(40));
    assert!(
        forty < one + 0.5,
        "40 edits read the sources {forty:.1} times, one edit {one:.1}"
    );
}

fn find_file(directory: &Path, text: &str) -> PathBuf {
    let mut pending = vec![directory.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if fs::read_to_string(&path).is_ok_and(|content| content.contains(text)) {
                return path;
            }
        }
    }
    panic!("no cached file contains {text:?}");
}

/// Permissions take part in the locked tree's hash, so they are put back.
fn replace_read_only_file(path: &Path, bytes: &[u8]) {
    let permissions = fs::metadata(path).unwrap().permissions();
    let mut writable = permissions.clone();
    #[cfg(unix)]
    std::os::unix::fs::PermissionsExt::set_mode(&mut writable, 0o644);
    #[cfg(not(unix))]
    writable.set_readonly(false);
    fs::set_permissions(path, writable).unwrap();
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, permissions).unwrap();
}

fn overlay(language: &str, finland: &str) -> String {
    format!(
        "id: overlay.translation.{language}\nkind: translation\ntranslations:\n  direct:\n    Finland: {finland}\n"
    )
}

const MANIFEST: &str = r#"include_roots:
  - shared
base: deck.yaml
overlays:
  overlay.translation.da:
    file: da.yaml
    kind: translation
targets:
  da-standard:
    overlays:
      - overlay.translation.da
languages:
  da:
    display_name: Danish
    translation_overlays:
      base: overlay.translation.da
    primary_target: standard
    targets:
      standard: da-standard
translation_profile:
  metadata_categories:
    - key: deck-metadata
      label: Deck metadata
      paths:
        - deck.name
        - deck.description
"#;

const DECK: &str = r#"deck:
  id: deck.freshness
  name: Freshness
  description: !include text/description.md
  adapter_ids: {}
note_types:
  note-type.country:
    name: Country
    field_order:
      - field.country
      - field.capital
    fields:
      field.country:
        name: Country
      field.capital:
        name: Capital
    card_template_order:
      - template.capital
    card_templates:
      template.capital:
        name: Capital
        question_format: '{{Country}}'
        answer_format: '{{Capital}}'
        adapter_ids: {}
    styling: !include text/style.css
    adapter_ids: {}
notes:
  note.finland:
    note_type_id: note-type.country
    fields:
      field.country: Finland
      field.capital: Helsinki
    tags: []
    adapter_ids: {}
media:
  media.fi:
    path: flags/fi.png
    sha256: ''
tombstones: []
"#;

const DEPENDENCY_DECK: &str = r#"deck:
  id: deck.dependency
  name: Dependency
  description: ''
  adapter_ids: {}
note_types: {}
notes: {}
media: {}
tombstones: []
"#;
