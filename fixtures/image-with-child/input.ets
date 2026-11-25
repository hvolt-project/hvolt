@Entry
@Component
struct ImageWithChild {
  build() {
    Column() {
      Image('/data/storage/el2/base/haps/entry/files/pic.png') {
        Text('inner')
      }
    }
  }
}
