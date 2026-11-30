// Probe: where the reference writes `Reusable(X);` when the reusable child carries an attribute
// chain (the `__Common__` frame hvolt opens ahead of the recycle container).
@Reusable({ memoryOptimizationStrategy: ReusableMemOptStrategy.DEFAULT })
@Component
struct AttrCard {
  @Prop label: string = 'x'
  build() {
    Text(this.label)
  }
}

@Entry
@Component
struct Index {
  build() {
    Column() {
      AttrCard({ label: 'a' })
        .width(20)
        .height(10)
    }
  }
}
