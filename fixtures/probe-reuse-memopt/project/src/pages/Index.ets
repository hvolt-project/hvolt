// Probe: `@Reusable({ memoryOptimizationStrategy: … })`, declared in the SDK since 26.0.0
// (`ReusableOptions.memoryOptimizationStrategy`).
//
// `process_component_class.js` emits a method calling
// `super['__setReusableMemOptStrategy__Internal'](memOptParam)` when a decorator carries that
// property; the fixture's project raises `compatible_sdk_version` to 26.0.0 so the path is live.
@Reusable({ memoryOptimizationStrategy: ReusableMemOptStrategy.DEFAULT })
@Component
struct ReuseMemOptCard {
  build() {
    Text('x')
  }
}

@Entry
@Component
struct Index {
  build() {
    Column() {
      ReuseMemOptCard()
    }
  }
}
