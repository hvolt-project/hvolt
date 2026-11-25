@Entry
@Component
struct RefreshWithTwo {
  build() {
    Column() {
      Refresh({ refreshing: false }) {
        Text('a')
        Text('b')
      }
    }
  }
}
