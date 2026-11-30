// Probe: SUPER_ARGS ("args") — sendable class synthesis emits `super(...args)`.
@Sendable
class SendableBase {
  a: number = 1;
}

@Sendable
class SendableDerived extends SendableBase {
  b: number = 2;
}

@Entry
@Component
struct Index {
  build() {
    Column() {
      Text('s')
    }
  }
}
