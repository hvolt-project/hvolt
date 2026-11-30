@Entry
@Component
struct Index {
  build() {
    Column() {
      XComponent({ id: 'xc', type: XComponentType.SURFACE }) {
        Text('child')
      }
    }
  }
}
