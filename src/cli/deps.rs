//! The package cache and the project's dependency views.
//!
//! The cache is shared by every project on the machine and survives `hvolt clean`, which is why
//! it gets its own report and its own tidy-up: an entry is only removed when a person asks for
//! it, and `prune` prints what it would delete unless it is told to act.
//!
//! The leaf is ohpm's dependency surface in hvolt's own model (`hvolt.toml` declares, `vendor/`
//! holds what the build reads, the shared cache holds what was downloaded): `list` and `info`
//! read the cache, `root` names the tree the build resolves against, `script` and `version` read
//! and write a package's `oh-package.json5`, and `update` decides what can move and moves it
//! through `dep fetch`'s own path. Registry *writes* (publish, dist-tags) stay out of scope: they
//! need credentials hvolt does not have and are not part of a build.

use std::fs;
use std::path::{Path, PathBuf};

use crate::build::deps::manifest::PackageManifest;
use crate::build::deps::query;
use crate::build::deps::query::human;
use crate::build::deps::update as update_plan;
use crate::build::deps::{manifest, npm_cache, registry};

/// One `<name>[@<version>]` argument.
fn split_target(target: &str) -> (String, Option<String>) {
    match target.rfind('@') {
        Some(index) if index > 0 => (
            target[..index].to_string(),
            Some(target[index + 1..].to_string()),
        ),
        _ => (target.to_string(), None),
    }
}

/// The cache's own listing.
pub(crate) fn list() {
    let found = query::entries();
    if found.is_empty() {
        println!(
            "dependencies: cache is empty at {}",
            npm_cache::root().display()
        );
        return;
    }
    let mut total = 0;
    for entry in &found {
        let size = query::size_of(&entry.path);
        total += size;
        println!("{}  {}", entry.coordinates(), human(size));
    }
    println!("{} package(s), {}", found.len(), human(total));
}

/// Every registry dependency the project declares, with what it resolves to today.
pub(crate) fn list_project() {
    let resolved = match query::project_resolution(Path::new(".")) {
        Ok(resolved) => resolved,
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    };
    if resolved.is_empty() {
        println!("dependencies: this project declares no registry dependency");
        return;
    }
    for resolution in &resolved {
        let pin = resolution
            .locked
            .as_deref()
            .map(|version| format!("@{version}"))
            .unwrap_or_default();
        let mut notes = vec![format!("declared {}", resolution.declared)];
        if let Some(vendored) = &resolution.vendored {
            notes.push(format!("vendor {vendored}"));
        }
        if resolution.locked.is_some() && !resolution.cached {
            notes.push("not in the cache".to_string());
        }
        println!("{}{}  {}", resolution.name, pin, notes.join(", "));
    }
    println!("{} dependency(ies) declared", resolved.len());
}

/// One package's metadata: from the cache, and with `--remote` from the registry as well.
pub(crate) fn info(target: &str, remote: bool) {
    let (name, version) = split_target(target);
    let entries = query::entries();
    let found = query::find(&entries, &name, version.as_deref());
    let mut printed = false;
    for entry in &found {
        match query::PackageInfo::read(entry) {
            Ok(info) => print_info(&info),
            Err(e) => {
                crate::support::cli::fail("IO", e.to_string());
            }
        }
        printed = true;
    }
    if !printed && !remote {
        crate::support::cli::fail(
            "DEPS.NOT_FOUND",
            format!(
                "{name} is not in the shared cache at {} — `hvolt deps info --remote {target}` asks the registry instead",
                npm_cache::root().display()
            ),
        );
    }
    if remote {
        print_registry(&name, version.as_deref());
    }
}

fn print_info(info: &query::PackageInfo) {
    if info.name.is_empty() {
        println!("{}", info.path.display());
    } else {
        println!("{}@{}", info.name, info.version);
    }
    if !info.description.is_empty() {
        println!("  description: {}", info.description);
    }
    if !info.license.is_empty() {
        println!("  license:     {}", info.license);
    }
    if !info.author.is_empty() {
        println!("  author:      {}", info.author);
    }
    if !info.main.is_empty() {
        println!("  main:        {}", info.main);
    }
    for (name, range) in &info.dependencies {
        println!("  dependency:  {name} {range}");
    }
    println!("  size:        {}", human(info.size));
    println!("  path:        {}", info.path.display());
}

/// What the registry says about a package, when the caller asked for it.
fn print_registry(name: &str, version: Option<&str>) {
    let document = match registry::document("default", name) {
        Ok(document) => document,
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    };
    let latest = document
        .get("dist-tags")
        .and_then(|tags| tags.get("latest"))
        .and_then(|latest| latest.as_str())
        .unwrap_or_default();
    println!("registry:");
    if !latest.is_empty() {
        println!("  latest:      {latest}");
    }
    let versions: Vec<&str> = document
        .get("versions")
        .and_then(|versions| versions.as_object())
        .map(|object| object.keys().map(String::as_str).collect())
        .unwrap_or_default();
    println!("  releases:    {}", versions.len());
    if let Some(wanted) = version {
        if versions.contains(&wanted) {
            println!("  {wanted}: published");
        } else {
            println!("  {wanted}: not a release the registry has");
        }
    }
    if let Some(description) = document.get("description").and_then(|v| v.as_str()) {
        if !description.is_empty() {
            println!("  description: {description}");
        }
    }
}

/// Where the project's dependency tree lives, or — with `--cache` — where the downloads live.
pub(crate) fn root(cache: bool) {
    if cache {
        println!("{}", npm_cache::root().display());
        return;
    }
    let project = std::fs::canonicalize(".").unwrap_or_else(|_| PathBuf::from("."));
    if !project.join("hvolt.toml").is_file() {
        crate::support::cli::fail(
            "IO",
            format!(
                "no hvolt.toml in {}: this is not an hvolt project",
                project.display()
            ),
        );
    }
    // `ohpm root` prints `<project>/oh_modules`; the tree hvolt's build reads is `vendor/`.
    println!("{}", project.join("vendor").display());
}

/// List a package's scripts, or run one of them.
pub(crate) fn script(name: Option<&str>, args: &[String]) {
    let manifest = match PackageManifest::load(Path::new(".")) {
        Ok(manifest) => manifest,
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    };
    let scripts = manifest.scripts();
    let Some(name) = name else {
        if scripts.is_empty() {
            println!("no scripts in {}", manifest.path.display());
            return;
        }
        for (name, command) in &scripts {
            println!("{name}: {command}");
        }
        return;
    };
    let Some(command) = scripts.get(name) else {
        let available: Vec<&str> = scripts.keys().map(String::as_str).collect();
        crate::support::cli::fail(
            "CLI.USAGE",
            format!(
                "no script '{name}' in {} (scripts: {})",
                manifest.path.display(),
                available.join(", ")
            ),
        );
    };
    let mut line = command.clone();
    for argument in args {
        line.push(' ');
        line.push_str(&quote_argument(argument));
    }
    println!("> {name}: {line}");
    let mut process = if cfg!(windows) {
        let mut process = std::process::Command::new("cmd");
        process.arg("/C").arg(&line);
        process
    } else {
        let mut process = std::process::Command::new("sh");
        process.arg("-c").arg(&line);
        process
    };
    match process.status() {
        Ok(status) if status.success() => {}
        Ok(status) => crate::support::cli_exit(
            status
                .code()
                .unwrap_or_else(|| crate::support::result::Exit::Internal.as_i32()),
        ),
        Err(e) => {
            crate::support::cli::fail("IO", format!("run script '{name}': {e}"));
        }
    }
}

/// One argument as a POSIX shell words it.
fn quote_argument(argument: &str) -> String {
    if !argument.is_empty()
        && argument
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@+".contains(c))
    {
        return argument.to_string();
    }
    format!("'{}'", argument.replace('\'', r"'\''"))
}

/// Print a package's version, or bump it.
pub(crate) fn version(argument: Option<&str>) {
    let mut manifest = match PackageManifest::load(Path::new(".")) {
        Ok(manifest) => manifest,
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    };
    let Some(current) = manifest.version() else {
        crate::support::cli::fail(
            "IO",
            format!(
                "{} declares no version (add \"version\" to it, or set one with \
             `hvolt deps version 1.0.0`)",
                manifest.path.display()
            ),
        );
    };
    let name = manifest.name();
    let Some(argument) = argument else {
        if name.is_empty() {
            println!("{current}");
        } else {
            println!("{name}: '{current}'");
        }
        return;
    };
    let next = match manifest::next_version(&current, argument) {
        Ok(next) => next,
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    };
    if let Err(e) = manifest.set_version(&next) {
        crate::support::cli::fail("IO", e.to_string());
    }
    if name.is_empty() {
        println!("{next}");
    } else {
        println!("{name}: '{next}'");
    }
}

/// Which dependencies can move, and optionally move them.
pub(crate) fn update(names: &[String], act: bool, remote: bool) {
    let mut plan = match update_plan::plan(Path::new("."), remote) {
        Ok(plan) => plan,
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    };
    if !names.is_empty() {
        for name in names {
            if !plan.changes.iter().any(|change| &change.name == name) {
                crate::support::cli::fail(
                    "CLI.USAGE",
                    format!("{name} is not a registry dependency this project declares"),
                );
            }
        }
        plan.changes.retain(|change| names.contains(&change.name));
        plan.skipped.retain(|name| !names.contains(name));
    }
    if plan.changes.is_empty() {
        println!("no registry dependency to update");
        return;
    }
    for change in &plan.changes {
        let origin = match change.origin {
            Some(update_plan::Origin::Cache) => "cache",
            Some(update_plan::Origin::Registry) => "registry",
            None => "unresolved",
        };
        match (&change.newest, &change.current) {
            (Some(newest), Some(current)) if newest == current => {
                println!("✓ {}@{current} (up to date)", change.name)
            }
            (Some(newest), Some(current)) => {
                println!(
                    "{}: {current} → {newest} (declared {}, {origin})",
                    change.name, change.declared
                )
            }
            (Some(newest), None) => {
                println!(
                    "{}: → {newest} (declared {}, {origin})",
                    change.name, change.declared
                )
            }
            (None, Some(current)) => println!(
                "{}@{current}: no newer release the {} can see (declared {})",
                change.name,
                if remote { "registry" } else { "cache" },
                change.declared
            ),
            (None, None) => println!("{}: unresolved (declared {})", change.name, change.declared),
        }
    }
    if !plan.skipped.is_empty() {
        println!(
            "{} path dependency(ies) left alone: {}",
            plan.skipped.len(),
            plan.skipped.join(", ")
        );
    }
    let moving = plan.moving().len();
    if moving == 0 {
        println!("all dependencies are up to date");
        return;
    }
    if !act {
        println!("{moving} dependency(ies) can move; rerun with --yes to fetch them");
        return;
    }
    match update_plan::apply(Path::new("."), &plan) {
        Ok(fetched) => {
            for item in &fetched {
                println!("✓ {}@{} → {}", item.package, item.version, item.vendor);
            }
            println!("{} package(s) updated", fetched.len());
        }
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    }
}

/// Re-check that every installed package still has its manifest.
pub(crate) fn verify() {
    let found = query::entries();
    let mut bad = 0;
    for entry in &found {
        let manifest = entry.path.join("oh-package.json5");
        if !manifest.is_file() {
            println!("✗ {}: no oh-package.json5", entry.coordinates());
            bad += 1;
            continue;
        }
        let text = fs::read_to_string(&manifest).unwrap_or_default();
        if text.trim().is_empty() {
            println!("✗ {}: oh-package.json5 is empty", entry.coordinates());
            bad += 1;
        }
    }
    if bad == 0 {
        println!("✓ {} package(s) intact", found.len());
    } else {
        println!(
            "{bad} of {} package(s) incomplete; rerun the build to fetch them again",
            found.len()
        );
        crate::support::cli::exit_with_code("GATE.FINDINGS");
    }
}

/// Remove installed packages (and stale locks/unpack directories).
pub(crate) fn prune(act: bool) {
    match crate::build::deps::registry::sweep_leftovers() {
        Ok(0) => {}
        Ok(swept) => println!("swept {swept} leftover lock/unpack directory(ies)"),
        Err(e) => eprintln!("✗ {e}"),
    }
    let found = query::entries();
    let mut total = 0;
    for entry in &found {
        total += query::size_of(&entry.path);
        if act {
            match fs::remove_dir_all(&entry.path) {
                Ok(()) => println!("removed {}", entry.coordinates()),
                Err(e) => println!("✗ {}: {e}", entry.coordinates()),
            }
        } else {
            println!("would remove {}", entry.coordinates());
        }
    }
    if found.is_empty() {
        println!("nothing to prune");
    } else if act {
        println!("removed {} package(s), {}", found.len(), human(total));
    } else {
        println!(
            "{} package(s), {} — rerun with --yes to remove",
            found.len(),
            human(total)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scoped_name_without_a_version_is_all_name() {
        assert_eq!(
            split_target("@ohos/hypium"),
            ("@ohos/hypium".to_string(), None)
        );
        assert_eq!(
            split_target("@ohos/hypium@1.0.30"),
            ("@ohos/hypium".to_string(), Some("1.0.30".to_string()))
        );
        assert_eq!(split_target("liba"), ("liba".to_string(), None));
        assert_eq!(
            split_target("liba@2.0.0"),
            ("liba".to_string(), Some("2.0.0".to_string()))
        );
    }

    #[test]
    fn script_arguments_are_quoted_the_way_a_shell_reads_them() {
        assert_eq!(quote_argument("plain"), "plain");
        assert_eq!(quote_argument("--flag=1"), "--flag=1");
        assert_eq!(quote_argument("two words"), "'two words'");
        assert_eq!(quote_argument(""), "''");
        assert_eq!(quote_argument("it's"), r"'it'\''s'");
    }
}
