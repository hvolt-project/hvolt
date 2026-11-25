@Entry
@Component
struct ToggleButtonTwo {
  build() {
    Column() {
      Toggle({ type: ToggleType.Button }) {
        Text('a')
        Text('b')
      }
    }
  }
}
