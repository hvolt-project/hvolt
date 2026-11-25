@Extend(Text)
@AnimatableExtend(Text)
function fancy(value: number): void {}

@Entry
@Component
struct ExtendAnimatableConflict {
  build() {
    Column() {
      Text('conflict')
    }
  }
}
