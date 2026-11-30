// Probe: XComponent container form spelled `XComponentType.COMPONENT`
// (`XCOMPONENTTYPE` + `XCOMPONENTTYPE_CONTAINER`).
@Entry
@Component
struct Index {
  build() {
    Column() {
      XComponent({ id: 'xc', type: XComponentType.COMPONENT }) {
        Text('child')
      }
    }
  }
}
