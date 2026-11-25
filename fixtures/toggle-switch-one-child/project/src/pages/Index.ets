@Entry
@Component
struct ToggleSwitchOne {
  build() {
    Column() {
      Toggle({ type: ToggleType.Switch }) {
        Text('a')
      }
    }
  }
}
