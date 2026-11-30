@Entry
@Component
struct Index {
  build() {
    Column() {
      XComponent({ id: 'xc', type: 1 }) {
        Text('child')
      }
    }
  }
}
