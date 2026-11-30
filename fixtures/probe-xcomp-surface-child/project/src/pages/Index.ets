// Probe: a NON-container XComponent (`type: 'surface'`) that carries a child component.
// The reference admits children only for the container form (`isXComponentContainer`), so this
// side of the predicate is what the container constants change.
@Entry
@Component
struct Index {
  build() {
    Column() {
      XComponent({ id: 'xc', type: 'surface' }) {
        Text('child')
      }
    }
  }
}
