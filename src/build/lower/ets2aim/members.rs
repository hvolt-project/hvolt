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
        // The class comes from `kind`, so the name stored beside it is the type argument it
        // carries: `private __x: ObservedPropertySimplePU<number>` reads back as
        // `ObservedPropertySimplePU` + `number`, not as the whole declaration.
        //
        // The same `FieldInfo::type_text` the `StateField`'s annotation is built from, so the
        // name and that annotation state one thing. It is stored as a name, not as a
        // `TypeAnnotation`: this node exists only so the declaration and the factory call can
        // be spelled, and neither needs a source slice or a span.
        type_name: info.type_text.clone(),
        span,
    });
    // `.ets` 路径上 oxc 类型节点已在 `ets_component.rs` 切成 `FieldInfo::type_text`，这里只有
    // 文本；投影从同一份文本算，与 facts 同源（设计 §3.2）。
    let field_type = match info.type_text.as_deref() {
        Some(text) => crate::aim::types::field_type_from_text(text),
        None => aim::FieldType::none(),
    };
    aim::StateField {
        name: info.name.clone(),
        // The declared type as a name, beside the annotation it was read from: the same
        // `FieldInfo::type_text` the backstore's `type_name` already carries (S9-0).
        type_name: info.type_text.clone(),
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
        // The stage field is a plain `(start, end)` pair; AIM's span is built here, at the
        // boundary, so neither `stage` nor the node type has to know the other side's range.
        key_span: info
            .key_span
            .map(|(start, end)| aim::AimSpan::new(start as u32, end as u32)),
        field_type,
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
