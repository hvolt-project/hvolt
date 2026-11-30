//! The member pass: a `struct`'s decorated fields into `aim::StateField`.
//!
//! The backstore and accessor are decided here, for V1, by the rules
//! `stage/process_component_member.rs` already carries -- this module only re-reads them onto the
//! AIM node:
//!
//! - `createVariableInitStatement` gives each decorator one construction: `@Consume` a
//!   `this.initializeConsume(..)` lookup, `@StorageLink` / `@StorageProp` the AppStorage factory,
//!   `@LocalStorageLink` / `@LocalStorageProp` the LocalStorage factory, and everything else
//!   `new <class>(..)` with the class `ets::types::observed_class` selects from the decorator and
//!   whether the declared type is simple;
//! - `field_declaration_text` writes `private __x: <class><T>` plus `get`/`set` for every V1
//!   member it gives a backstore to, and `immutableDecorators` (`@ObjectLink`) drops the setter.
//!
//! A V2 member is not this module's judgement: it keeps the declaration as written, and its
//! decorators (`@Local`, `@Param`, ...) are not V1 field decorators, so `FieldInfo::decorator`
//! answers `None` and the member carries neither a backstore nor an accessor.

use crate::aim::node as aim;
use crate::build::stage::process_component_class::{file_facts, is_simple_type_text};
use crate::build::stage::utils::FieldInfo;

use super::{anchor, span_at};

/// The class the field is declared with, read from the same source the emitter uses.
///
/// `v1_backstore_type` returns a class *name* (a `pre_define` constant, whose value is the
/// source spelling). Mapping it back through the same table keeps this pass from growing a
/// second opinion about the protocol.
fn declared_kind(info: &FieldInfo, source: &str) -> Option<aim::BackstoreKind> {
    let decorator = info.decorator()?;
    let simple = is_simple(info, source);
    let name = crate::build::stage::process_component_member::v1_backstore_type(decorator, simple);
    Some(match name {
        "ObservedPropertySimplePU" => aim::BackstoreKind::ObservedPropertySimplePU,
        "ObservedPropertyObjectPU" => aim::BackstoreKind::ObservedPropertyObjectPU,
        "ObservedPropertyAbstractPU" => aim::BackstoreKind::ObservedPropertyAbstractPU,
        "SynchedPropertySimpleOneWayPU" => aim::BackstoreKind::SynchedPropertySimpleOneWayPU,
        "SynchedPropertySimpleTwoWayPU" => aim::BackstoreKind::SynchedPropertySimpleTwoWayPU,
        "SynchedPropertyObjectOneWayPU" => aim::BackstoreKind::SynchedPropertyObjectOneWayPU,
        "SynchedPropertyObjectTwoWayPU" => aim::BackstoreKind::SynchedPropertyObjectTwoWayPU,
        "SynchedPropertyNesedObjectPU" => aim::BackstoreKind::SynchedPropertyNesedObjectPU,
        other => {
            debug_assert!(
                false,
                "v1_backstore_type returned an unknown class: {other}"
            );
            return None;
        }
    })
}

/// One decorated member: the name, the type it was written with, the decorators that decide
/// which backstore it becomes, and the backstore and accessor the V1 protocol derives from them.
pub(super) fn state_field_of(info: &FieldInfo, source: &str) -> aim::StateField {
    let span = span_at(anchor(source, info.offset, &info.name), info.name.len());
    let backstore = backstore_kind(info, source).map(|kind| aim::Backstore {
        kind,
        // `v1_backstore_type` documents the asymmetry on purpose: a `@Link` whose type is not
        // simple *declares* `SynchedPropertySimpleOneWayPU` while its constructor builds
        // `SynchedPropertyObjectTwoWayPU`. Compute the declaration side from the same function
        // so the two can never drift, and keep `None` when they agree.
        declared_as: declared_kind(info, source)
            .filter(|declared| std::mem::discriminant(declared) != std::mem::discriminant(&kind)),
        // The class comes from `kind`, so the annotation stored beside it is the type argument
        // it carries: `private __x: ObservedPropertySimplePU<number>` reads back as
        // `ObservedPropertySimplePU` + `number`, not as the whole declaration.
        type_annotation: info.type_text.as_ref().map(|text| aim::TypeAnnotation {
            raw: text.clone(),
            span,
        }),
        span,
    });
    aim::StateField {
        name: info.name.clone(),
        // The printing facts, taken from the same source the emitter reads: the accessibility
        // word as written (V1 defaults to `private` at print time, not here), `readonly`, `?`,
        // the initializer, and a keyed decorator's argument.
        accessibility: info.accessibility.clone(),
        is_readonly: info.is_readonly,
        is_optional: info.is_optional,
        initial: info.initial.clone(),
        // The raw value, without quotes: `StringLiteral` carries the content and the printer
        // adds the quotes. `key_literal()` already quotes, so using it here would print
        // `'"localKey"'`.
        key: info.key_value.clone(),
        key_span: info.key_span,
        type_annotation: info.type_text.as_ref().map(|text| aim::TypeAnnotation {
            raw: text.clone(),
            span,
        }),
        decorators: info
            .decorators
            .iter()
            .map(|name| aim::Decorator {
                name: name.clone(),
                arguments: Vec::new(),
                is_call: false,
                span,
            })
            .collect(),
        // The typed accessor exists exactly when the backstore does. `field_declaration_text`
        // emits the get/set pair for every V1 member it gives a backstore to, and a member with
        // no backstore (plain, `@BuilderParam`, `@Watch` alone, custom decorator) gets neither.
        accessor: backstore.as_ref().map(|_| aim::Accessor {
            // `immutableDecorators` (`@ObjectLink`, `@BuilderParam`, `@Env`) get no setter.
            has_setter: !info.is_immutable(),
            span,
        }),
        backstore,
        span,
    }
}

/// The backstore a V1 member is constructed with, or `None` when it gets none.
///
/// Every arm is one branch of `stage/process_component_member.rs`; the constructor each one names
/// is the thing `aim2es` has to pick, which is why the kind records the construction and not only
/// the class:
///
/// - `Consume` -> `this.initializeConsume(..)` (`updateConsumeProperty`);
/// - `StorageLink` / `StorageProp` -> `this.createStorageLink` / `this.createStorageProp`
///   (`updateStoragePropAndLinkProperty`);
/// - everything else -> `new <class>(..)`, the class being `ets::types::observed_class`
///   (`updateObservedPropertyPU`, `updateSynchedPropertyOneWayPU`,
///   `updateSynchedPropertyTwoWayPU`, `SynchedPropertyNesedObjectPU`).
///
/// `FieldInfo::decorator` answering `None` is what makes a member backstore-less here: it reads
/// `V1_FIELD_DECORATORS`, the set `processStateDecorators` gives a backstore to, so a plain field,
/// `@BuilderParam`, `@Watch` alone and a custom-decorator member all fall out with no arm of their
/// own.
fn backstore_kind(info: &FieldInfo, source: &str) -> Option<aim::BackstoreKind> {
    use aim::BackstoreKind as Kind;
    match info.decorator()? {
        // The ancestor's property is looked up by key, never constructed here, so the backstore
        // keeps the lookup's own name instead of a class.
        "Consume" => Some(Kind::InitializeConsume),
        // AppStorage owns the value; the factory is named by the field's decorator alone.
        "StorageLink" => Some(Kind::CreateStorageLink),
        "StorageProp" => Some(Kind::CreateStorageProp),
        // LocalStorage has its own pair of factory calls (`pre_define.rs:439-440`,
        // `process_component_member.rs` `@LocalStorage*` arm builds them on the declaration
        // itself). `v1_backstore_type` still declares the field as
        // `ObservedPropertyAbstractPU`, so the two sides differ here -- `declared_as` carries
        // that, `kind` carries the factory the constructor calls.
        "LocalStorageLink" => Some(Kind::CreateLocalStorageLink),
        "LocalStorageProp" => Some(Kind::CreateLocalStorageProp),
        // `updateObservedPropertyPU` / `updateSynchedProperty*PU`: the decorator picks the family,
        // `createTypeReferencePU`'s `isSimpleType` picks simple vs object inside it.
        "State" | "Provide" => Some(if is_simple(info, source) {
            Kind::ObservedPropertySimplePU
        } else {
            Kind::ObservedPropertyObjectPU
        }),
        "Prop" => Some(if is_simple(info, source) {
            Kind::SynchedPropertySimpleOneWayPU
        } else {
            Kind::SynchedPropertyObjectOneWayPU
        }),
        "Link" => Some(if is_simple(info, source) {
            Kind::SynchedPropertySimpleTwoWayPU
        } else {
            Kind::SynchedPropertyObjectTwoWayPU
        }),
        // Every `@ObjectLink` is the nested-object form: the decorator is the whole judgement and
        // the declared type plays no part (`observed_class`'s `("ObjectLink", _)` arm).
        "ObjectLink" => Some(Kind::SynchedPropertyNesedObjectPU),
        _ => None,
    }
}

/// `isSimpleType`, the declaration-side half the backstore class depends on.
///
/// `stage/process_component_class.rs` owns this judgement (an enum declaration counts as simple, a
/// `type` alias is read through its body, a literal union counts), so this pass asks it with the
/// same `FileFacts` the V1 pipeline builds -- a `@State` on an enum must not become an
/// `ObservedPropertyObjectPU` here while the emitter calls it simple.
///
/// `file_facts` tokenizes the whole source and this pass is asked once per member, so the
/// scan repeats for every member whose class depends on the type (measured: 815us for the
/// 49KB `fixtures/configuration-page/input.ets`, 38 decorated members). That is affordable
/// only while this front end is off the pipeline; once it is wired in, `mod.rs` should build
/// the facts once per file and hand them down -- a signature change this module does not make
/// on its own.
fn is_simple(info: &FieldInfo, source: &str) -> bool {
    is_simple_type_text(info.type_text.as_deref(), &file_facts(source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::compile::ets_source_map::SourcePosition;

    /// The name every synthetic member uses. No decorator and no type in these tests contains it.
    const NAME: &str = "probe";

    /// A `FieldInfo` as `ets_component` would have recorded it, restricted to what this pass reads.
    fn field(source: &str, ty: Option<&str>, decorators: &[&str]) -> FieldInfo {
        FieldInfo {
            name: NAME.to_string(),
            position: SourcePosition { line: 1, column: 1 },
            offset: source.find(NAME).unwrap_or(0),
            is_readonly: false,
            is_static: false,
            accessibility: None,
            comment: Vec::new(),
            comment_indent: 0,
            trailing_comment: Vec::new(),
            watch_method: None,
            decorators: decorators.iter().map(|name| (*name).to_string()).collect(),
            decorator_texts: decorators.iter().map(|name| format!("@{name}")).collect(),
            key_expr: None,
            key_span: None,
            key_value: None,
            type_text: ty.map(str::to_string),
            is_optional: false,
            initial: None,
        }
    }

    /// The variant a member's backstore takes, for a member written
    /// `@<decorator> probe: <ty>` in a file that declares nothing else.
    fn kind_for(decorator: &str, ty: Option<&str>) -> aim::BackstoreKind {
        let source = match ty {
            Some(ty) => format!("@{decorator} {NAME}: {ty};"),
            None => format!("@{decorator} {NAME};"),
        };
        let info = field(&source, ty, &[decorator]);
        state_field_of(&info, &source)
            .backstore
            .expect("this member is decorated and takes a backstore")
            .kind
    }

    /// `BackstoreKind` carries no `PartialEq` / `Debug` (its contract is `node.rs`'s and this
    /// module may not change it), so the tests compare the variant's own name. The match is
    /// exhaustive on purpose: a new variant in `node.rs` has to be classified here.
    fn variant(kind: &aim::BackstoreKind) -> &'static str {
        use aim::BackstoreKind::*;
        match kind {
            ObservedPropertySimplePU => "ObservedPropertySimplePU",
            ObservedPropertyObjectPU => "ObservedPropertyObjectPU",
            ObservedPropertyAbstractPU => "ObservedPropertyAbstractPU",
            SynchedPropertySimpleOneWayPU => "SynchedPropertySimpleOneWayPU",
            SynchedPropertySimpleTwoWayPU => "SynchedPropertySimpleTwoWayPU",
            SynchedPropertyObjectOneWayPU => "SynchedPropertyObjectOneWayPU",
            SynchedPropertyObjectTwoWayPU => "SynchedPropertyObjectTwoWayPU",
            SynchedPropertyNesedObjectPU => "SynchedPropertyNesedObjectPU",
            CreateStorageLink => "CreateStorageLink",
            CreateStorageProp => "CreateStorageProp",
            CreateLocalStorageLink => "CreateLocalStorageLink",
            CreateLocalStorageProp => "CreateLocalStorageProp",
            InitializeConsume => "InitializeConsume",
        }
    }

    /// `@State` and `@Provide` share one pair of observed-property backstores, split by the type.
    #[test]
    fn state_and_provide_split_on_the_declared_type() {
        for decorator in ["State", "Provide"] {
            assert_eq!(
                variant(&kind_for(decorator, Some("number"))),
                "ObservedPropertySimplePU",
                "@{decorator} on a number"
            );
            assert_eq!(
                variant(&kind_for(decorator, Some("Date"))),
                "ObservedPropertyObjectPU",
                "@{decorator} on an object"
            );
        }
    }

    /// `@Prop` is the one-way pair, `@Link` the two-way pair, both split the same way.
    #[test]
    fn prop_and_link_split_on_the_declared_type() {
        assert_eq!(
            variant(&kind_for("Prop", Some("string"))),
            "SynchedPropertySimpleOneWayPU"
        );
        assert_eq!(
            variant(&kind_for("Prop", Some("Date"))),
            "SynchedPropertyObjectOneWayPU"
        );
        assert_eq!(
            variant(&kind_for("Link", Some("boolean"))),
            "SynchedPropertySimpleTwoWayPU"
        );
        assert_eq!(
            variant(&kind_for("Link", Some("Date"))),
            "SynchedPropertyObjectTwoWayPU"
        );
    }

    /// `@ObjectLink` is the nested-object form whatever the declared type is.
    #[test]
    fn object_link_is_always_the_nested_object_form() {
        for ty in [Some("Date"), Some("number"), None] {
            assert_eq!(
                variant(&kind_for("ObjectLink", ty)),
                "SynchedPropertyNesedObjectPU",
                "@ObjectLink on {ty:?}"
            );
        }
    }

    /// The three decorators whose backstore is a factory call keep the call, and `@Consume` is the
    /// lookup: none of them falls back to a `new <class>(..)` form.
    #[test]
    fn storage_and_consume_keep_their_factory_call() {
        assert_eq!(
            variant(&kind_for("StorageLink", Some("string"))),
            "CreateStorageLink"
        );
        assert_eq!(
            variant(&kind_for("StorageProp", Some("string"))),
            "CreateStorageProp"
        );
        assert_eq!(
            variant(&kind_for("Consume", Some("string"))),
            "InitializeConsume"
        );
    }

    /// `@LocalStorage*` is the pair whose construction and declaration disagree: the field is
    /// declared `ObservedPropertyAbstractPU` (`v1_backstore_type`) while the constructor calls
    /// its own factory. Both halves must survive -- `kind` for the call, `declared_as` for the
    /// declaration -- which is why `Backstore` carries two.
    #[test]
    fn local_storage_splits_construction_from_declaration() {
        for (decorator, constructed) in [
            ("LocalStorageLink", "CreateLocalStorageLink"),
            ("LocalStorageProp", "CreateLocalStorageProp"),
        ] {
            let source = format!("@{decorator} {NAME}: string;");
            let info = field(&source, Some("string"), &[decorator]);
            let backstore = state_field_of(&info, &source)
                .backstore
                .expect("a decorated member takes a backstore");
            assert_eq!(variant(&backstore.kind), constructed, "@{decorator}");
            assert_eq!(
                backstore.declared_as.as_ref().map(variant),
                Some("ObservedPropertyAbstractPU"),
                "@{decorator} declares the abstract class"
            );
        }
    }

    /// The body of a printed class, one trimmed line per member.
    ///
    /// The emitter's `field_declaration_text` produces an intermediate string with four-space
    /// indentation; codegen produces the final file with tabs and the class wrapper around it.
    /// Comparing the lines themselves is what the two stages can be held to: layout belongs to
    /// codegen, and the golden files check that separately.
    fn member_lines(text: &str) -> String {
        text.lines()
            .filter(|line| !line.starts_with("class ") && line.trim() != "}")
            .map(str::trim)
            // `oxc_codegen` decides quoting globally (`Codegen::quote`), so a literal the AIM
            // printer synthesizes comes out single-quoted while the emitter's own
            // `format!("\"{name}\"")` writes double. The two are the same literal; comparing
            // them at the quote level would only record which side spelled it.
            .map(|line| line.replace('\'', "\""))
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The AIM printer and the emitter must produce the same bytes for the same member.
    ///
    /// This is the comparison the whole layer exists for: `ets2aim` states the member, the
    /// printer writes it back, and the result is held to what
    /// `process_component_member::field_declaration_text` already produces. A member that
    /// disagrees is either a fact AIM did not carry or a rule the printer got wrong; both show
    /// up here rather than in a built artifact.
    #[test]
    fn the_aim_printer_writes_the_same_member_the_emitter_does() {
        use crate::aim::backend::component as printer;
        let protocols = ["State", "Prop", "Link", "ObjectLink", "Provide", "Consume"];
        let types = [Some("number"), Some("string"), Some("Date")];
        for decorator in protocols {
            for ty in types {
                let source = match ty {
                    Some(ty) => format!("@{decorator} {NAME}: {ty};"),
                    None => format!("@{decorator} {NAME};"),
                };
                let info = field(&source, ty, &[decorator]);
                let lowered = state_field_of(&info, &source);
                let ours = member_lines(&printer::print_member_text(&lowered, &source));
                let facts = crate::build::stage::process_component_class::file_facts(&source);
                let theirs = crate::build::stage::process_component_member::field_declaration_text(
                    &info,
                    &facts,
                    &[],
                );
                assert_eq!(ours, member_lines(&theirs), "@{decorator} on {ty:?}");
            }
        }
    }

    /// The same comparison on real sources rather than constructed ones.
    ///
    /// Every member of every `.ets` fixture is lowered, printed from AIM, and compared to the
    /// emitter's own output. Constructed cases prove the rules; this proves the facts. The
    /// report is one line per fixture so a difference points at the file it came from.
    #[test]
    fn every_member_of_every_fixture_prints_the_same() {
        use crate::aim::backend::component as printer;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let mut checked = 0usize;
        let mut differences: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(&root).expect("fixtures") {
            let Ok(entry) = entry else { continue };
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for file in entries.flatten() {
                let path = file.path();
                if path.extension().and_then(|e| e.to_str()) != Some("ets") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let components = match crate::build::lower::ets2aim::lower_components(&text) {
                    Ok(components) => components,
                    Err(_) => continue,
                };
                if components.is_empty() {
                    continue;
                }
                let Ok(file) = crate::build::lower::ets_component::read_component_file(&text, &[])
                else {
                    continue;
                };
                let facts = crate::build::stage::process_component_class::file_facts(&text);
                for info in file.components.iter().flat_map(|c| c.fields.iter()) {
                    if info.is_static {
                        continue;
                    }
                    let lowered = state_field_of(info, &text);
                    let ours = member_lines(&printer::print_member_text(&lowered, &text));
                    let theirs = member_lines(
                        &crate::build::stage::process_component_member::field_declaration_text(
                            info,
                            &facts,
                            &[],
                        ),
                    );
                    checked += 1;
                    if ours != theirs {
                        let name = &info.name;
                        differences.push(format!(
                            "{}::{name}\n  aim:    {ours:?}\n  emitter: {theirs:?}",
                            dir.file_name().unwrap().to_string_lossy()
                        ));
                    }
                }
            }
        }
        eprintln!("checked {checked} members, {} differ", differences.len());
        for line in differences.iter().take(20) {
            eprintln!("  {line}");
        }
        assert!(
            differences.is_empty(),
            "{} member(s) print differently",
            differences.len()
        );
    }

    /// Where construction and declaration agree, `declared_as` stays `None` so a printer knows
    /// there is nothing to reconcile.
    #[test]
    fn an_agreeing_member_carries_no_second_class() {
        let source = format!("@State {NAME}: number;");
        let info = field(&source, Some("number"), &["State"]);
        let backstore = state_field_of(&info, &source)
            .backstore
            .expect("a decorated member takes a backstore");
        assert!(backstore.declared_as.is_none(), "@State: both sides agree");
    }

    /// `isSimpleType` counts an enum declaration, so the facts have to come from the source: the
    /// same type text is simple only in the file that declares the enum.
    #[test]
    fn an_enum_type_is_simple_only_where_the_file_declares_it() {
        let declared =
            "enum Kind { A, B }\n@Component\nstruct Probe {\n  @State probe: Kind = Kind.A;\n}\n";
        let info = field("  @State probe: Kind = Kind.A;", Some("Kind"), &["State"]);
        let with_enum = state_field_of(&info, declared);
        assert_eq!(
            variant(&with_enum.backstore.expect("backstore").kind),
            "ObservedPropertySimplePU"
        );

        // The same member and type text, in a file that declares no `Kind`: an unknown name is an
        // object type, which is what the V1 pass reports too.
        let undeclared = "@Component\nstruct Probe {\n  @State probe: Kind = Kind.A;\n}\n";
        let info = field("  @State probe: Kind = Kind.A;", Some("Kind"), &["State"]);
        let without = state_field_of(&info, undeclared);
        assert_eq!(
            variant(&without.backstore.expect("backstore").kind),
            "ObservedPropertyObjectPU"
        );
    }

    /// The typed accessor: a `get`/`set` pair for every member with a backstore, no setter for
    /// `@ObjectLink` (`immutableDecorators`).
    #[test]
    fn the_accessor_has_a_setter_except_for_object_link() {
        for (decorator, has_setter) in [
            ("State", true),
            ("Prop", true),
            ("Link", true),
            ("Provide", true),
            ("Consume", true),
            ("StorageLink", true),
            ("StorageProp", true),
            ("ObjectLink", false),
        ] {
            let source = format!("@{decorator} {NAME}: number;");
            let info = field(&source, Some("number"), &[decorator]);
            let accessor = state_field_of(&info, &source)
                .accessor
                .expect("a member with a backstore has an accessor");
            assert_eq!(accessor.has_setter, has_setter, "@{decorator}");
        }
    }

    /// A member with no backstore gets no accessor either: a plain field, `@BuilderParam`, and a
    /// `@Watch` written on its own (`V1_FIELD_DECORATORS` has none of them).
    #[test]
    fn a_member_without_a_backstore_has_no_accessor() {
        for decorators in [vec![], vec!["BuilderParam"], vec!["Watch"]] {
            let source = format!("{NAME}: number = 0;");
            let info = field(&source, Some("number"), &decorators);
            let field_node = state_field_of(&info, &source);
            assert!(field_node.backstore.is_none(), "{decorators:?}");
            assert!(field_node.accessor.is_none(), "{decorators:?}");
        }
    }

    /// The kind and the class the V1 constructor names must not drift apart: for every decorator
    /// `observed_class` answers for, the variant this pass records is that class.
    #[test]
    fn the_class_kinds_agree_with_the_constructor_the_v1_pass_names() {
        for decorator in ["State", "Provide", "Prop", "Link"] {
            for (ty, simple) in [("number", true), ("Date", false)] {
                assert_eq!(
                    variant(&kind_for(decorator, Some(ty))),
                    crate::build::ets_compile::observed_class(decorator, simple),
                    "@{decorator} on {ty}"
                );
            }
        }
        // `@ObjectLink` names one class for both halves.
        assign_object_link(Some("number"), true);
        assign_object_link(Some("Date"), false);
    }

    fn assign_object_link(ty: Option<&str>, simple: bool) {
        assert_eq!(
            variant(&kind_for("ObjectLink", ty)),
            crate::build::ets_compile::observed_class("ObjectLink", simple),
            "@ObjectLink on {ty:?}"
        );
    }

    /// The pass keeps the rest of the member as read: the decorators without their `@`, the type
    /// text verbatim, and the span on the member's own name.
    #[test]
    fn the_member_keeps_its_decorators_type_and_span() {
        let source = "@State probe: Array<string> = [];";
        let info = field(source, Some("Array<string>"), &["State"]);
        let field_node = state_field_of(&info, source);
        assert_eq!(
            field_node
                .type_annotation
                .as_ref()
                .map(|annotation| annotation.raw.as_str()),
            Some("Array<string>")
        );
        assert_eq!(
            field_node
                .backstore
                .as_ref()
                .and_then(|backstore| backstore.type_annotation.as_ref())
                .map(|annotation| annotation.raw.as_str()),
            Some("Array<string>")
        );
        let decorators: Vec<&str> = field_node
            .decorators
            .iter()
            .map(|decorator| decorator.name.as_str())
            .collect();
        assert_eq!(decorators, vec!["State"]);
        assert_eq!(
            &source[field_node.span.start as usize..field_node.span.end as usize],
            NAME
        );
    }
}
