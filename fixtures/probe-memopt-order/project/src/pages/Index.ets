// Probe: the order of the V1 `resetStateVarsOnReuse` statements when @Link and @Consume
// interleave in the source.
@Entry
@Component
struct Index {
  @State a: number = 1
  @State b: number = 2
  @Provide pOne: string = 'p1'
  @Provide pTwo: string = 'p2'
  build() {
    Column() {
      MemberCard({ linkOne: $a, linkTwo: $b })
    }
  }
}

@Reusable({ memoryOptimizationStrategy: ReusableMemOptStrategy.DEFAULT })
@Component
struct MemberCard {
  @Link linkOne: number
  @Consume pOne: string
  @Link linkTwo: number
  @Consume pTwo: string
  build() {
    Text('x')
  }
}
