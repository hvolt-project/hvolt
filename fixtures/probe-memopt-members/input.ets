// Probe: the V1 `resetStateVarsOnReuse` body the reference emits at compatible 26, next to
// `@Reusable({ memoryOptimizationStrategy: … })`.
@Entry
@Component
struct Index {
  @State shared: number = 1
  build() {
    Column() {
      MemberCard({ label: 'a', shared: $shared })
    }
  }
}

@Reusable({ memoryOptimizationStrategy: ReusableMemOptStrategy.DEFAULT })
@Component
struct MemberCard {
  @State count: number = 0
  @Prop label: string = 'x'
  @Link shared: number
  plain: number = 3
  aboutToAppear(): void {
    this.count = 0
  }
  build() {
    Text(this.label)
  }
}
