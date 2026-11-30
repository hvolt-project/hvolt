// Probe: static-view custom component emission (markStatic / needsUpdate).
//
// In the reference (`process_custom_component.js::createStaticIf`) a child whose struct has no
// member decorated by any built-in decorator is a "static view" (`isStaticViewCollection`), and
// the full-update call site then guards `child.markStatic()` behind `!child.needsUpdate()`.
// The probe keeps the parent trivial and the child decoration-free so that the only variable is
// that predicate.
@Component
struct PlainChild {
  label: string = "plain";

  build() {
    Text(this.label)
  }
}

@Entry
@Component
struct Index {
  build() {
    Column() {
      PlainChild({ label: "child" })
    }
  }
}
