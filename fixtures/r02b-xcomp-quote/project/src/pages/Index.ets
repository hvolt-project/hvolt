// Probe: XCOMPONENT_DOUBLE_QUOTATION + XCOMPONENT_SINGLE_QUOTATION ("component" both forms).
@Entry
@Component
struct Index {
  build() {
    Column() {
      XComponent({ id: 'xd', type: "component" }) {
        Text('d')
      }
      XComponent({ id: 'xs', type: 'component' }) {
        Text('s')
      }
    }
  }
}
