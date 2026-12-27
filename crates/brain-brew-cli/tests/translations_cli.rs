use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use brain_brew_formats::{canonical_yaml, manifest};

#[test]
fn translations_json_has_a_versioned_success_envelope_and_valid_error_envelope() {
    let dir = temp_dir("translations-json-envelope");
    write_workspace(&dir, "Helsinki", STALE_ONLY_OVERLAY);
    let success = run([
        "translations",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--json",
    ]);
    assert!(success.status.success(), "stderr: {}", stderr(&success));
    let success_json: serde_json::Value =
        serde_json::from_slice(&success.stdout).expect("JSON-mode success is valid JSON");
    assert_eq!(success_json["schema_version"], 1);
    assert_eq!(success_json["kind"], "translation_report");
    assert!(success_json["reports"].is_array());
    assert!(success_json["applied"].is_object());

    let malformed = dir.join("malformed.yaml");
    fs::write(&malformed, "base: [not a manifest").unwrap();
    let failure = run([
        "translations",
        "--manifest",
        malformed.to_str().unwrap(),
        "--json",
    ]);
    assert!(!failure.status.success());
    assert!(stderr(&failure).is_empty());
    let error_json: serde_json::Value =
        serde_json::from_slice(&failure.stdout).expect("JSON-mode error is valid JSON");
    assert_eq!(error_json["error"]["schema_version"], 1);
    assert_eq!(error_json["error"]["command"], "translations");
}

#[test]
fn resolve_confirm_and_replace_promote_current_stale_records() {
    let confirm_dir = temp_dir("translations-confirm-promote");
    write_workspace(&confirm_dir, "Helsinki City", STALE_ONLY_OVERLAY);
    let confirm = run([
        "translations",
        "--manifest",
        confirm_dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--resolve",
        "confirm",
        "--old-source",
        "Helsinki",
        "--new-source",
        "Helsinki City",
    ]);
    assert!(confirm.status.success(), "stderr: {}", stderr(&confirm));
    assert!(
        fs::read_to_string(confirm_dir.join("da.yaml"))
            .unwrap()
            .contains("Helsinki City: Helsingfors")
    );

    let replace_dir = temp_dir("translations-replace-promote");
    write_workspace(&replace_dir, "Helsinki City", STALE_ONLY_OVERLAY);
    let replace = run([
        "translations",
        "--manifest",
        replace_dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--resolve",
        "replace",
        "--old-source",
        "Helsinki",
        "--new-source",
        "Helsinki City",
        "--translation",
        "Helsingfors stad",
    ]);
    assert!(replace.status.success(), "stderr: {}", stderr(&replace));
    assert!(
        fs::read_to_string(replace_dir.join("da.yaml"))
            .unwrap()
            .contains("Helsinki City: Helsingfors stad")
    );
}

#[test]
fn resolve_deletes_shadowed_stale_record_and_clears_strict_verify() {
    let dir = temp_dir("translations-shadowed-delete");
    write_workspace(&dir, "Helsinki City", SHADOWED_STALE_OVERLAY);

    let strict_before = run([
        "verify",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-release",
    ]);
    assert!(!strict_before.status.success());
    assert!(
        command_text(&strict_before).contains("translation stale strict policy failed"),
        "stdout: {}\nstderr: {}",
        stdout(&strict_before),
        stderr(&strict_before)
    );

    let resolved = run([
        "translations",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--resolve",
        "confirm",
        "--old-source",
        "Helsinki",
        "--new-source",
        "Helsinki City",
    ]);
    assert!(resolved.status.success(), "stderr: {}", stderr(&resolved));
    let overlay = fs::read_to_string(dir.join("da.yaml")).unwrap();
    assert!(overlay.contains("Helsinki City: Helsingfors by"));
    assert!(!overlay.contains("stale_translations"));

    let strict_after = run([
        "verify",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-release",
    ]);
    assert!(
        strict_after.status.success(),
        "stderr: {}",
        stderr(&strict_after)
    );

    let replace_dir = temp_dir("translations-shadowed-delete-replace");
    write_workspace(&replace_dir, "Helsinki City", SHADOWED_STALE_OVERLAY);
    let replace = run([
        "translations",
        "--manifest",
        replace_dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--resolve",
        "replace",
        "--old-source",
        "Helsinki",
        "--new-source",
        "Helsinki City",
        "--translation",
        "ignored replacement for shadowed record",
    ]);
    assert!(replace.status.success(), "stderr: {}", stderr(&replace));
    let replace_overlay = fs::read_to_string(replace_dir.join("da.yaml")).unwrap();
    assert!(replace_overlay.contains("Helsinki City: Helsingfors by"));
    assert!(!replace_overlay.contains("stale_translations"));
    assert!(!replace_overlay.contains("ignored replacement for shadowed record"));
}

#[test]
fn translations_argument_conflicts_are_reported_before_execution() {
    let cases = [
        (
            ["translations", "--target", "da", "--all-targets"].as_slice(),
            "choose --all-targets or --target",
        ),
        (
            ["translations", "--interactive", "--json"].as_slice(),
            "choose --interactive or --json",
        ),
        (
            ["translations", "--resolve", "confirm", "--apply"].as_slice(),
            "choose --resolve or --apply",
        ),
        (
            ["translations", "--resolve", "replace"].as_slice(),
            "--resolve replace requires --translation",
        ),
        (
            ["translations", "--translation", "tekst"].as_slice(),
            "require --resolve",
        ),
    ];

    for (args, expected) in cases {
        let output = run_vec(args);
        assert!(
            !output.status.success(),
            "args {args:?} unexpectedly succeeded"
        );
        if args.contains(&"--json") {
            assert!(
                stderr(&output).is_empty(),
                "args {args:?} stderr: {}",
                stderr(&output)
            );
            let json: serde_json::Value =
                serde_json::from_slice(&output.stdout).expect("JSON-mode error is valid JSON");
            assert_eq!(json["error"]["version"], 1);
            assert!(
                json["error"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains(expected)),
                "args {args:?} JSON: {json}"
            );
        } else {
            assert!(
                stderr(&output).contains(expected),
                "args {args:?} stderr: {}",
                stderr(&output)
            );
        }
    }
}

#[test]
fn strict_verify_attributes_a_final_stack_fallback_to_the_introducing_extension() {
    let dir = temp_dir("translations-stack-owner");
    write_workspace(
        &dir,
        "Helsinki",
        r#"id: overlay.translation.da
kind: translation
translations:
  ignore_paths:
    - 'deck.*'
    - 'note_types.*'
    - 'notes.*.fields.field.country'
  direct:
    Helsinki: Helsingfors
"#,
    );
    fs::write(
        dir.join("hardcore.yaml"),
        r#"id: overlay.extension.hardcore
kind: extension
notes:
  note.finland:
    intent: merge
    fields:
      field.capital:
        intent: replace
        value: Capital City
        expected_base:
          value: Helsingfors
"#,
    )
    .unwrap();
    fs::write(
        dir.join("brainbrew.yaml"),
        r#"base: deck.yaml
overlays:
  overlay.translation.da:
    file: da.yaml
    kind: translation
  overlay.extension.hardcore:
    file: hardcore.yaml
    kind: extension
    depends_on:
      - overlay.translation.da
targets:
  da-release:
    overlays:
      - overlay.extension.hardcore
    translation_coverage: strict
"#,
    )
    .unwrap();
    let manifest_path = dir.join("brainbrew.yaml");
    let formatted_manifest = manifest::format_str(&fs::read_to_string(&manifest_path).unwrap())
        .expect("test manifest formats");
    fs::write(&manifest_path, formatted_manifest).unwrap();
    let extension_path = dir.join("hardcore.yaml");
    let formatted_extension =
        canonical_yaml::overlay_format_str(&fs::read_to_string(&extension_path).unwrap())
            .expect("test extension formats");
    fs::write(&extension_path, formatted_extension).unwrap();

    let output = run([
        "verify",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-release",
    ]);

    assert!(!output.status.success());
    let text = command_text(&output);
    assert!(text.contains("Capital City"), "{text}");
    assert!(text.contains("overlay.extension.hardcore"), "{text}");
    assert!(!text.contains("overlay.translation.da ("), "{text}");
}

#[test]
fn multi_star_ignore_path_globs_filter_translation_coverage() {
    let dir = temp_dir("translations-multi-star-glob");
    write_workspace(&dir, "Helsinki", MULTI_STAR_IGNORE_OVERLAY);

    let output = run([
        "translations",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--status",
        "missing",
        "--full",
    ]);

    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(!stdout(&output).contains("Helsinki"));
}

#[test]
fn stale_precedence_uses_direct_translation_while_reporting_stale_record() {
    let dir = temp_dir("translations-stale-precedence");
    write_workspace(&dir, "Helsinki City", SHADOWED_STALE_OVERLAY);

    let compose = run([
        "compose",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
    ]);
    assert!(compose.status.success(), "stderr: {}", stderr(&compose));
    assert!(stdout(&compose).contains("Helsingfors by"));
    assert!(!stdout(&compose).contains("Gammelt Helsingfors"));

    let report = run([
        "translations",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--status",
        "stale_translation",
        "--json",
    ]);
    assert!(report.status.success(), "stderr: {}", stderr(&report));
    let json: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(
        json["reports"][0]["entries"][0]["translated"],
        "Helsingfors by"
    );
}

#[test]
fn apply_rewrites_inline_empty_translations_map_without_duplicate_key() {
    let dir = temp_dir("translations-inline-empty-map");
    write_workspace(
        &dir,
        "Helsinki",
        r#"id: overlay.translation.da
kind: translation
translations: {} # empty scaffold
"#,
    );

    let output = run([
        "translations",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--source",
        "Helsinki",
        "--apply",
        "--full",
        "--no-interactive",
    ]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));

    let overlay = fs::read_to_string(dir.join("da.yaml")).unwrap();
    assert_eq!(overlay.matches("translations:").count(), 1);
    assert!(!overlay.contains("translations: {}"));
    canonical_yaml::overlay_from_str(&overlay).expect("rewritten overlay parses");
}

#[test]
fn apply_preserves_unrelated_scalar_include_and_canonically_rewrites_overlay() {
    let dir = temp_dir("translations-apply-include");
    fs::create_dir_all(dir.join("content")).unwrap();
    fs::write(dir.join("content/finland.txt"), "Finland på dansk\n").unwrap();
    write_workspace(
        &dir,
        "Helsinki",
        r#"id: overlay.translation.da
kind: translation
translations:
  direct:
    Finland: !include content/finland.txt
"#,
    );

    let output = run([
        "translations",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--source",
        "Helsinki",
        "--apply",
        "--full",
        "--no-interactive",
    ]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));

    let overlay = fs::read_to_string(dir.join("da.yaml")).unwrap();
    assert!(overlay.contains("Finland: !include content/finland.txt\n"));
    assert!(overlay.contains("Helsinki: Helsinki\n"));
    let formatted_again = run(["fmt", dir.join("da.yaml").to_str().unwrap()]);
    assert!(
        formatted_again.status.success(),
        "stderr: {}",
        stderr(&formatted_again)
    );
    assert_eq!(fs::read_to_string(dir.join("da.yaml")).unwrap(), overlay);
    assert_eq!(
        fs::read_to_string(dir.join("content/finland.txt")).unwrap(),
        "Finland på dansk\n"
    );
}

#[test]
fn mutating_translation_command_requires_recovery_before_planning() {
    let dir = temp_dir("translations-recovery-first");
    write_workspace(
        &dir,
        "Helsinki",
        "id: overlay.translation.da\nkind: translation\ntranslations: {}\n",
    );
    let overlay_path = dir.join("da.yaml");
    let before = fs::read(&overlay_path).unwrap();
    let pending = dir.join(".brainbrew-transactions/txn-corrupt");
    fs::create_dir_all(&pending).unwrap();
    fs::write(pending.join("journal.json"), b"not a journal").unwrap();

    let output = run([
        "translations",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--target",
        "da-standard",
        "--apply",
        "--full",
        "--no-interactive",
    ]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("workspace transaction recovery failed"));
    assert_eq!(fs::read(overlay_path).unwrap(), before);
    assert!(pending.exists(), "explicit recovery state must be retained");
}

#[test]
fn all_target_apply_commits_every_overlay_as_one_recoverable_workspace_plan() {
    let dir = temp_dir("translations-multi-file-plan");
    write_workspace(
        &dir,
        "Helsinki",
        "id: overlay.translation.da\nkind: translation\ntranslations: {}\n",
    );
    fs::write(
        dir.join("nb.yaml"),
        "id: overlay.translation.nb\nkind: translation\ntranslations: {}\n",
    )
    .unwrap();
    fs::write(
        dir.join("brainbrew.yaml"),
        r#"base: deck.yaml
overlays:
  overlay.translation.da:
    file: da.yaml
    kind: translation
  overlay.translation.nb:
    file: nb.yaml
    kind: translation
targets:
  da-standard:
    overlays:
      - overlay.translation.da
  nb-standard:
    overlays:
      - overlay.translation.nb
"#,
    )
    .unwrap();

    let output = run([
        "translations",
        "--manifest",
        dir.join("brainbrew.yaml").to_str().unwrap(),
        "--all-targets",
        "--source",
        "Helsinki",
        "--apply",
        "--full",
        "--no-interactive",
    ]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    for overlay in ["da.yaml", "nb.yaml"] {
        let source = fs::read_to_string(dir.join(overlay)).unwrap();
        assert!(
            source.contains("Helsinki: Helsinki\n"),
            "{overlay}: {source}"
        );
        assert_eq!(canonical_yaml::overlay_format_str(&source).unwrap(), source);
    }
    let control = dir.join(".brainbrew-transactions");
    if control.exists() {
        let pending = fs::read_dir(control)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .collect::<Vec<_>>();
        assert!(
            pending.is_empty(),
            "completed transaction left a pending journal"
        );
    }
}

#[test]
fn all_targets_report_the_first_broken_target_with_its_typed_diagnostics() {
    let dir = temp_dir("translations-two-broken-targets");
    write_broken_targets(&dir);

    for (selection, target, message) in [
        (
            vec!["--all-targets"],
            "a-broken",
            r#"deck.name: expected base value "Wrong A", found "Geography""#,
        ),
        (
            vec!["--target", "b-broken"],
            "b-broken",
            r#"deck.name: expected base value "Wrong B", found "Geography""#,
        ),
    ] {
        let manifest = dir.join("brainbrew.yaml");
        let mut args = vec!["translations", "--manifest", manifest.to_str().unwrap()];
        args.extend(selection);

        let text = run_vec(&args);
        assert_eq!(text.status.code(), Some(1));
        assert_eq!(stdout(&text), "");
        assert_eq!(stderr(&text), format!("{message}\n"));

        args.push("--json");
        let json = run_vec(&args);
        assert_eq!(json.status.code(), Some(1));
        assert_eq!(stderr(&json), "");
        let error: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
        let error = &error["error"];
        assert_eq!(error["command"], "translations");
        assert_eq!(error["code"], "expected_base_mismatch");
        assert_eq!(error["context"]["target"], target);
        assert_eq!(
            error["context"]["overlay"],
            format!("overlay.patch.{target}")
        );
        assert_eq!(error["diagnostics"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn all_targets_report_plan_and_compose_errors_in_target_order() {
    // The first target composes badly and the second cannot be planned, then
    // the other way round: whichever target comes first is the one reported.
    let dir = temp_dir("translations-mixed-broken-targets");
    write_broken_targets(&dir);
    let manifest = dir.join("brainbrew.yaml");
    let args = [
        "translations",
        "--manifest",
        manifest.to_str().unwrap(),
        "--all-targets",
    ];
    let valid = fs::read_to_string(&manifest).unwrap();

    let unplannable = "  UNPLANNABLE:\n    extends: missing\n    overlays: []\n";
    fs::write(
        &manifest,
        format!(
            "{valid}{}",
            unplannable.replace("UNPLANNABLE", "z-unplannable")
        ),
    )
    .unwrap();
    let compose_first = stderr(&run(args));
    assert!(compose_first.contains("Wrong A"), "{compose_first}");
    assert!(!compose_first.contains("missing"), "{compose_first}");

    fs::write(
        &manifest,
        format!("{valid}{}", unplannable.replace("UNPLANNABLE", "a-aaa")),
    )
    .unwrap();
    let plan_first = stderr(&run(args));
    assert!(
        plan_first.contains(r#"manifest target "missing" does not exist"#),
        "{plan_first}"
    );
    assert!(!plan_first.contains("Wrong"), "{plan_first}");
}

#[test]
fn context_filters_keep_only_units_of_the_reported_entries() {
    let dir = temp_dir("translations-context-filter");
    write_workspace(&dir, "Finland", MULTI_STAR_IGNORE_OVERLAY);
    let units = |extra: &[&str]| {
        let manifest = dir.join("brainbrew.yaml");
        let mut args = vec![
            "translations",
            "--manifest",
            manifest.to_str().unwrap(),
            "--target",
            "da-standard",
            "--json",
        ];
        args.extend(extra);
        let output = run_vec(&args);
        assert!(output.status.success(), "stderr: {}", stderr(&output));
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let addresses = |rows: &serde_json::Value, status: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row[status].clone(),
                    row["path"].clone(),
                    row["source"].clone(),
                    row["context"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };

    for filter in [
        &[][..],
        &["--duplicates"],
        &["--source", "Finland"],
        &["--status", "ignored"],
        &["--field", "country"],
        &["--source", "matches nothing"],
    ] {
        let report = units(filter);
        let context = units(&[filter, &["--context"]].concat());
        assert_eq!(
            addresses(&context["contexts"][0]["units"], "status"),
            addresses(&report["reports"][0]["entries"], "category"),
            "{filter:?}"
        );
    }
}

#[test]
fn interactive_apply_validates_sources_as_they_are_on_disk_after_the_prompts() {
    let dir = temp_dir("translations-apply-fresh-validation");
    let overlay = "id: overlay.translation.da\nkind: translation\ntranslations: {}\n";
    write_workspace(&dir, "Helsinki", overlay);
    let mut child = Command::new(env!("CARGO_BIN_EXE_brainbrew"))
        .args([
            "translations",
            "--manifest",
            dir.join("brainbrew.yaml").to_str().unwrap(),
            "--all-targets",
            "--path-prefix",
            "notes.note.finland.fields.field.capital",
            "--language",
            "da",
            "--apply",
            "--interactive",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // The row prompt only appears once the reports have been planned, so the
    // base deck breaks after planning and before validation.
    let mut stdout = child.stdout.take().unwrap();
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains("Rows to edit") {
        let mut byte = [0];
        assert_eq!(
            stdout.read(&mut byte).unwrap(),
            1,
            "command ended before its row prompt: {}",
            String::from_utf8_lossy(&seen)
        );
        seen.extend(byte);
    }
    fs::write(dir.join("deck.yaml"), "deck: [broken after planning\n").unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"\n\n\n\n\n\n")
        .unwrap();
    stdout.read_to_end(&mut seen).unwrap();
    let output = child.wait_with_output().unwrap();

    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("deck.yaml"),
        "stderr: {}",
        stderr(&output)
    );
    assert_eq!(
        fs::read_to_string(dir.join("da.yaml")).unwrap(),
        overlay,
        "a failed validation writes nothing"
    );
}

/// Two targets whose patches both disagree with the base deck name.
fn write_broken_targets(dir: &Path) {
    write_workspace(dir, "Helsinki", MULTI_STAR_IGNORE_OVERLAY);
    for (file, target, wrong) in [
        ("a.yaml", "a-broken", "Wrong A"),
        ("b.yaml", "b-broken", "Wrong B"),
    ] {
        fs::write(
            dir.join(file),
            format!(
                "id: overlay.patch.{target}\nkind: patch\ndeck:\n  name:\n    intent: replace\n    value: Patched\n    expected_base:\n      value: {wrong}\n"
            ),
        )
        .unwrap();
    }
    fs::write(
        dir.join("brainbrew.yaml"),
        r#"base: deck.yaml
overlays:
  overlay.patch.a-broken:
    file: a.yaml
    kind: patch
  overlay.patch.b-broken:
    file: b.yaml
    kind: patch
  overlay.translation.da:
    file: da.yaml
    kind: translation
targets:
  a-broken:
    overlays:
      - overlay.translation.da
      - overlay.patch.a-broken
  b-broken:
    overlays:
      - overlay.patch.b-broken
  c-standard:
    overlays:
      - overlay.translation.da
"#,
    )
    .unwrap();
}

fn write_workspace(dir: &Path, current_capital: &str, overlay: &str) {
    fs::write(
        dir.join("deck.yaml"),
        format!(
            r#"deck:
  id: deck.translation-cli
  name: Geography
  description: A fixture.
  adapter_ids: {{}}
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
        question_format: '{{{{Country}}}}'
        answer_format: '{{{{Capital}}}}'
        adapter_ids: {{}}
    styling: ''
    adapter_ids: {{}}
notes:
  note.finland:
    note_type_id: note-type.country
    fields:
      field.country: Finland
      field.capital: {current_capital}
    tags: []
    adapter_ids: {{}}
media: {{}}
tombstones: []
"#
        ),
    )
    .unwrap();
    fs::write(dir.join("da.yaml"), overlay).unwrap();
    fs::write(
        dir.join("brainbrew.yaml"),
        r#"base: deck.yaml
overlays:
  overlay.translation.da:
    file: da.yaml
    kind: translation
targets:
  da-release:
    overlays:
      - overlay.translation.da
    translation_coverage: strict
  da-standard:
    overlays:
      - overlay.translation.da
"#,
    )
    .unwrap();
}

fn run<const N: usize>(args: [&str; N]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_brainbrew"))
        .args(args)
        .output()
        .expect("command runs")
}

fn run_vec(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_brainbrew"))
        .args(args)
        .output()
        .expect("command runs")
}

fn command_text(output: &std::process::Output) -> String {
    format!("{}{}", stdout(output), stderr(output))
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn temp_dir(name: &str) -> PathBuf {
    let mut dir = std::env::temp_dir();
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    dir.push(format!("brain-brew-{name}-{unique}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

const STALE_ONLY_OVERLAY: &str = r#"id: overlay.translation.da
kind: translation
translations:
  ignore_paths:
    - 'deck.*'
    - 'note_types.*'
    - 'notes.*.fields.field.country'
stale_translations:
  - old_source: Helsinki
    new_source: Helsinki City
    target: Helsingfors
"#;

const SHADOWED_STALE_OVERLAY: &str = r#"id: overlay.translation.da
kind: translation
translations:
  ignore_paths:
    - 'deck.*'
    - 'note_types.*'
    - 'notes.*.fields.field.country'
  direct:
    Helsinki City: Helsingfors by
stale_translations:
  - old_source: Helsinki
    new_source: Helsinki City
    target: Gammelt Helsingfors
"#;

const MULTI_STAR_IGNORE_OVERLAY: &str = r#"id: overlay.translation.da
kind: translation
translations:
  ignore_paths:
    - 'deck.*'
    - 'note_types.*'
    - 'notes.*.fields.*capital'
  direct:
    Finland: Finland
"#;
