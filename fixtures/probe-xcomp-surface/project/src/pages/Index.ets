// Probe: the NON-container XComponent form (`type: 'surface'`), to attribute the missing second
// argument of `XComponent.create(…, "<bundle>/<module>")` to the container detection
// (`isXComponentContainer`) rather than to XComponent emission in general.
@Entry
@Component
struct Index {
  build() {
    Column() {
      XComponent({ id: 'xc', type: 'surface' })
    }
  }
}
