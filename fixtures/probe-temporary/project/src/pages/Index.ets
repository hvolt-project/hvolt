// Probe: the reference stages its emitted `.ts` under `<cachePath>/temporary/…`
// (`pre_define.TEMPORARY`). Nothing of that path may leak into the artifacts, so a trivial page
// is enough: if the staging name reached the output the comparison would see it.
@Entry
@Component
struct Index {
  build() {
    Column() {
      Text('temporary')
    }
  }
}
