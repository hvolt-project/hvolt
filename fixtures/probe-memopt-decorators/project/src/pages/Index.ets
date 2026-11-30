// Probe: which members contribute a statement to the V1 `resetStateVarsOnReuse` body at
// compatible 26 (`createResetStateVarsOnReuseForV1`).
@Observed
class Model {
  v: number = 0
}

@Entry
@Component
struct Index {
  @State shared: number = 1
  @State model: Model = new Model()
  @Provide consumed: string = 'p'
  build() {
    Column() {
      MemberCard({ label: 'a', shared: $shared, linkModel: this.model })
    }
  }
}

@Reusable({ memoryOptimizationStrategy: ReusableMemOptStrategy.DEFAULT })
@Component
struct MemberCard {
  @State count: number = 0
  @Prop label: string = 'x'
  @Link shared: number
  @ObjectLink linkModel: Model
  @Consume consumed: string
  @StorageLink('storageKey') storage: number = 0
  @LocalStorageLink('localKey') local: number = 0
  @Watch('onCount') @State watched: number = 1
  plain: number = 3
  onCount(): void {
  }
  build() {
    Text(this.label)
  }
}
