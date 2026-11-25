@ObservedV2
class BaseModel {
  count: number = 0;
}

@Observed
class ChildModel extends BaseModel {
  extra: number = 1;
}

@Entry
@Component
struct ObservedInheritV2 {
  build() {
    Column() {
      Text('x')
    }
  }
}
