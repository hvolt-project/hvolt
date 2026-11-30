// Probe: XComponent container form spelled with DOUBLE quotes (`XCOMPONENT_DOUBLE_QUOTATION`).
@Entry
@Component
struct Index {
  build() {
    Column() {
      XComponent({ id: 'xc', type: "component" }) {
        Text('child')
      }
    }
  }
}
