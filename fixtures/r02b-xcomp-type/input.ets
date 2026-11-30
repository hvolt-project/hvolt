// Probe: XCOMPONENTTYPE ("XComponentType") + XCOMPONENTTYPE_CONTAINER ("COMPONENT").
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
