@Entry
@Component
struct Probe {
  build() {
    Column() {
      Checkbox().contentModifier(undefined)
      Select([{ value: 'a' }]).menuItemContentModifier(undefined)
    }
  }
}
