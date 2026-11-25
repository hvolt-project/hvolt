@Entry
@Component
struct TextWithChild {
  build() {
    Column() {
      Text('outer') {
        Text('inner')
      }
    }
  }
}
