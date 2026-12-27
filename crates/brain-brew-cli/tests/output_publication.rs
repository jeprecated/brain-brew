//! Publication of generated output trees: staging failures, rollback, recovery.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use brain_brew_formats::media::sha256_hex;

/// More images than staging workers, so files queue behind one another.
const IMAGES: usize = 70;

struct Fixture {
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            temp: tempfile::tempdir().unwrap(),
        };
        fs::create_dir(fixture.path("media")).unwrap();
        for index in 0..IMAGES {
            fs::write(
                fixture.path("media").join(image(index)),
                format!("image {index}"),
            )
            .unwrap();
        }
        fixture.write_deck("Media integrity test.");
        fixture
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn output(&self) -> PathBuf {
        self.path("out")
    }

    /// Declare every image with the hash of its current source bytes.
    fn write_deck(&self, description: &str) {
        let media = (0..IMAGES)
            .map(|index| {
                let bytes = fs::read(self.path("media").join(image(index))).unwrap();
                format!(
                    "  media.i{index:03}:\n    path: {}\n    sha256: {}\n",
                    image(index),
                    sha256_hex(&bytes)
                )
            })
            .collect::<String>();
        fs::write(
            self.path("deck.yaml"),
            format!(
                r#"deck:
  id: deck.media
  name: Media
  description: {description}
  adapter_ids:
    crowdanki:uuid: 43c5ba66-9a65-11e8-90c9-a0481cc15658
note_types:
  note-type.media:
    name: Media
    field_order:
      - field.front
    fields:
      field.front:
        name: Front
    card_template_order:
      - template.media
    card_templates:
      template.media:
        name: Media
        question_format: '{{{{Front}}}}'
        answer_format: '{{{{FrontSide}}}}'
        adapter_ids: {{}}
    styling: ''
    adapter_ids:
      crowdanki:uuid: aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa
notes:
  note.media:
    note_type_id: note-type.media
    fields:
      field.front: !image media.i000
    tags: []
    adapter_ids:
      crowdanki:guid: media-guid
media:
{media}tombstones: []
"#
            ),
        )
        .unwrap();
    }

    fn export_args(&self) -> Vec<String> {
        [
            "export",
            "crowdanki",
            self.path("deck.yaml").to_str().unwrap(),
            "--media-root",
            self.path("media").to_str().unwrap(),
            "--out",
            self.output().to_str().unwrap(),
        ]
        .map(str::to_owned)
        .to_vec()
    }

    fn export(&self, force: bool, variables: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_brainbrew"));
        command.args(self.export_args());
        if force {
            command.arg("--force");
        }
        command.envs(variables.iter().copied());
        command.output().unwrap()
    }

    fn export_ok(&self, force: bool) {
        let result = self.export(force, &[]);
        assert!(result.status.success(), "{}", stderr(&result));
    }

    /// Hidden stages, backups, and journals beside the output.
    fn leftovers(&self) -> Vec<String> {
        let mut names = fs::read_dir(self.temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(".brainbrew-"))
            .collect::<Vec<_>>();
        names.sort();
        names
    }
}

fn image(index: usize) -> String {
    format!("i{index:03}.png")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Every file below `root` with its bytes, in path order.
fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(root: &Path, directory: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                files.push((relative, fs::read(&path).unwrap()));
            }
        }
    }
    let mut files = Vec::new();
    walk(root, root, &mut files);
    files.sort();
    files
}

#[test]
fn first_export_publishes_every_artifact_and_leaves_nothing_else() {
    let fixture = Fixture::new();
    fixture.export_ok(false);

    let files = tree(&fixture.output());
    assert_eq!(files.len(), IMAGES + 1);
    assert_eq!(files[0].0, Path::new("deck.json"));
    for (index, (path, bytes)) in files[1..].iter().enumerate() {
        assert_eq!(path, &Path::new("media").join(image(index)));
        assert_eq!(bytes, format!("image {index}").as_bytes());
    }
    assert!(fixture.leftovers().is_empty());
}

#[test]
fn a_staged_file_sync_failure_keeps_the_old_tree_and_removes_the_stage() {
    let fixture = Fixture::new();
    fixture.export_ok(false);
    fs::write(fixture.output().join("stale.bin"), b"stale").unwrap();
    let original = tree(&fixture.output());
    fixture.write_deck("Changed text.");

    let point = format!("stage-sync:media/{}", image(IMAGES / 2));
    let failed = fixture.export(true, &[("BRAINBREW_OUTPUT_FAIL_POINT", &point)]);

    assert!(!failed.status.success());
    assert!(
        stderr(&failed).contains(&format!("injected output failure at {point}")),
        "{}",
        stderr(&failed)
    );
    assert_eq!(tree(&fixture.output()), original);
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
}

/// A file-size limit makes real writes fail in several workers at once.
#[cfg(unix)]
#[test]
fn the_first_failing_write_in_artifact_order_is_reported() {
    let fixture = Fixture::new();
    fixture.export_ok(false);
    let original = tree(&fixture.output());
    for index in [20, 21, 22, 23, 60] {
        fs::write(
            fixture.path("media").join(image(index)),
            vec![b'x'; 512 * 1024],
        )
        .unwrap();
    }
    fixture.write_deck("Large images.");

    // `ulimit -f` counts 512-byte or 1024-byte blocks, depending on the shell.
    let failed = Command::new("sh")
        .args([
            "-c",
            "trap '' XFSZ; ulimit -f 128; exec \"$@\"",
            "sh",
            env!("CARGO_BIN_EXE_brainbrew"),
        ])
        .args(fixture.export_args())
        .arg("--force")
        .output()
        .unwrap();

    assert!(!failed.status.success());
    let error = stderr(&failed);
    assert!(
        error.contains(&format!("stage/media/{}: File too large", image(20))),
        "{error}"
    );
    assert_eq!(tree(&fixture.output()), original);
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
}
