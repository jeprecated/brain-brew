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

/// Reuse of unchanged files from the previous output through hard links.
#[cfg(unix)]
mod reuse {
    use std::collections::BTreeMap;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};

    use super::*;

    /// Inode, link count, and permission bits of every published file.
    fn inodes(root: &Path) -> BTreeMap<PathBuf, (u64, u64, u32)> {
        tree(root)
            .into_iter()
            .map(|(path, _)| {
                let metadata = fs::symlink_metadata(root.join(&path)).unwrap();
                let identity = (metadata.ino(), metadata.nlink(), metadata.mode() & 0o7777);
                (path, identity)
            })
            .collect()
    }

    fn media(index: usize) -> PathBuf {
        Path::new("media").join(image(index))
    }

    /// Published files kept from `before`; everything must be unshared again.
    fn reused(fixture: &Fixture, before: &BTreeMap<PathBuf, (u64, u64, u32)>) -> Vec<PathBuf> {
        let default_mode = fs::metadata(fixture.path("deck.yaml")).unwrap().mode() & 0o7777;
        let after = inodes(&fixture.output());
        for (path, (_, links, mode)) in &after {
            assert_eq!(*links, 1, "{} is still shared", path.display());
            assert_eq!(*mode, default_mode, "{} mode", path.display());
        }
        assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
        after
            .into_iter()
            .filter(|(path, (inode, ..))| before.get(path).is_some_and(|old| old.0 == *inode))
            .map(|(path, _)| path)
            .collect()
    }

    fn hidden(fixture: &Fixture, suffix: &str) -> PathBuf {
        let names = fixture.leftovers();
        let name = names.iter().find(|name| name.ends_with(suffix));
        fixture.path(name.unwrap_or_else(|| panic!("no {suffix} in {names:?}")))
    }

    fn crash(fixture: &Fixture, point: &str) {
        let crashed = fixture.export(
            true,
            &[
                ("BRAINBREW_OUTPUT_FAIL_POINT", point),
                ("BRAINBREW_OUTPUT_FAIL_MODE", "crash"),
            ],
        );
        assert!(
            stderr(&crashed).contains("interrupted"),
            "{}",
            stderr(&crashed)
        );
    }

    /// Recover without publishing again: the existing output is refused.
    fn recover_only(fixture: &Fixture) {
        let refused = fixture.export(false, &[]);
        assert!(
            stderr(&refused).contains("pass --force"),
            "{}",
            stderr(&refused)
        );
        assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
        for (path, (_, links, _)) in inodes(&fixture.output()) {
            assert_eq!(links, 1, "{} is still shared", path.display());
        }
    }

    #[test]
    fn unchanged_media_is_shared_with_the_backup_only_until_publication_finishes() {
        let fixture = Fixture::new();
        fixture.export_ok(false);
        let before = inodes(&fixture.output());
        fixture.write_deck("Changed text.");

        crash(&fixture, "before-publish");
        let staged = inodes(&hidden(&fixture, ".stage"));
        for index in 0..IMAGES {
            let (inode, links, _) = staged[&media(index)];
            assert_eq!((inode, links), (before[&media(index)].0, 2));
        }
        assert_eq!(staged[Path::new("deck.json")].1, 1);

        fixture.export_ok(true);
        assert_eq!(
            reused(&fixture, &before),
            (0..IMAGES).map(media).collect::<Vec<_>>()
        );
        let deck = fs::read_to_string(fixture.output().join("deck.json")).unwrap();
        assert!(deck.contains("Changed text."));
    }

    #[test]
    fn files_that_differ_in_any_way_are_written_afresh() {
        let fixture = Fixture::new();
        fixture.export_ok(false);
        let output = fixture.output();
        let set_mode = |index, mode| {
            let path = output.join(media(index));
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        fs::hard_link(output.join(media(1)), fixture.path("elsewhere.png")).unwrap();
        set_mode(2, 0o600);
        set_mode(3, 0o755);
        // Same length, different bytes, in the old output.
        fs::write(output.join(media(4)), "IMAGE 4").unwrap();
        // A changed source image.
        fs::write(fixture.path("media").join(image(5)), "new image 5").unwrap();
        fs::remove_file(output.join(media(6))).unwrap();
        fs::write(output.join("media/stale.png"), b"stale").unwrap();
        fixture.write_deck("Media integrity test.");
        let before = inodes(&output);
        let source = inodes(&fixture.path("media"));

        fixture.export_ok(true);

        let reused = reused(&fixture, &before);
        for index in 1..=6 {
            assert!(!reused.contains(&media(index)), "image {index} was reused");
        }
        for index in (0..1).chain(7..IMAGES) {
            assert!(
                reused.contains(&media(index)),
                "image {index} was rewritten"
            );
        }
        let files = tree(&output);
        assert_eq!(files.len(), IMAGES + 1);
        for index in 0..IMAGES {
            let expected = fs::read(fixture.path("media").join(image(index))).unwrap();
            assert_eq!(files[index + 1], (media(index), expected));
        }
        assert_eq!(fs::read(fixture.path("elsewhere.png")).unwrap(), b"image 1");
        assert_eq!(
            inodes(&fixture.path("media")),
            source,
            "source media must never be linked"
        );
    }

    #[test]
    fn a_filesystem_that_refuses_links_gets_copies() {
        let fixture = Fixture::new();
        fixture.export_ok(false);
        let original = tree(&fixture.output());
        let before = inodes(&fixture.output());

        let result = fixture.export(true, &[("BRAINBREW_OUTPUT_FAIL_POINT", "stage-link")]);

        assert!(result.status.success(), "{}", stderr(&result));
        assert_eq!(tree(&fixture.output()), original);
        assert!(reused(&fixture, &before).is_empty());
    }

    #[test]
    fn symlinks_in_the_old_output_are_refused_and_left_alone() {
        for directory in [false, true] {
            let fixture = Fixture::new();
            fixture.export_ok(false);
            let (link, moved) = if directory {
                (fixture.output().join("media"), fixture.path("moved"))
            } else {
                (fixture.output().join(media(1)), fixture.path("moved.png"))
            };
            fs::rename(&link, &moved).unwrap();
            symlink(&moved, &link).unwrap();
            let original = tree(&fixture.output());

            let refused = fixture.export(true, &[]);

            assert!(!refused.status.success());
            assert!(
                stderr(&refused).contains("unsupported type"),
                "{}",
                stderr(&refused)
            );
            assert_eq!(tree(&fixture.output()), original);
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
        }
    }

    #[test]
    fn a_failure_after_linking_leaves_the_old_tree_intact_and_unshared() {
        for point in [
            format!("stage-sync:media/{}", image(IMAGES - 1)),
            "before-publish".to_owned(),
            "after-publish".to_owned(),
        ] {
            let fixture = Fixture::new();
            fixture.export_ok(false);
            fs::write(fixture.output().join("stale.bin"), b"stale").unwrap();
            let original = tree(&fixture.output());
            let before = inodes(&fixture.output());
            fixture.write_deck("Changed text.");

            let failed = fixture.export(true, &[("BRAINBREW_OUTPUT_FAIL_POINT", &point)]);

            assert!(!failed.status.success());
            assert_eq!(tree(&fixture.output()), original, "{point}");
            assert_eq!(inodes(&fixture.output()), before, "{point}");
            assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
        }
    }

    #[test]
    fn recovery_from_every_uncertain_state_restores_the_old_tree() {
        type Interrupt = fn(&Fixture);
        let states: [(&str, Interrupt); 3] = [
            ("backup renamed", |_| {}),
            ("prepared, nothing renamed", |fixture| {
                fs::rename(hidden(fixture, ".backup"), fixture.output()).unwrap();
            }),
            ("published, not yet recorded", |fixture| {
                fs::rename(hidden(fixture, ".stage"), fixture.output()).unwrap();
            }),
        ];
        for (state, interrupt) in states {
            let fixture = Fixture::new();
            fixture.export_ok(false);
            fs::write(fixture.output().join("stale.bin"), b"stale").unwrap();
            let original = tree(&fixture.output());
            let before = inodes(&fixture.output());
            fixture.write_deck("Changed text.");
            crash(&fixture, "before-publish");
            interrupt(&fixture);

            recover_only(&fixture);

            assert_eq!(tree(&fixture.output()), original, "{state}");
            assert_eq!(inodes(&fixture.output()), before, "{state}");
        }
    }

    #[test]
    fn recovery_after_recorded_publication_keeps_the_new_tree() {
        for deleted in [0, IMAGES / 2, IMAGES] {
            let fixture = Fixture::new();
            fixture.export_ok(false);
            fs::write(fixture.output().join("stale.bin"), b"stale").unwrap();
            fixture.write_deck("Changed text.");
            crash(&fixture, "after-publish");
            let published = tree(&fixture.output());
            assert_eq!(published.len(), IMAGES + 1);
            // Interrupted while the backup was being deleted.
            let backup = hidden(&fixture, ".backup");
            for index in 0..deleted {
                fs::remove_file(backup.join(media(index))).unwrap();
            }

            recover_only(&fixture);

            assert_eq!(tree(&fixture.output()), published);
        }
    }
}
