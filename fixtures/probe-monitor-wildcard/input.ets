@ObservedV2
class WildModel {
  @Trace size: number = 1;
}

@Entry
@ComponentV2
struct MonitorWildcardProbe {
  @Local model: WildModel = new WildModel();

  @Monitor({ enableWildcard: true }, 'model.size')
  onSize() {
    return 0;
  }

  build() {
    Column() {
      Text(`${this.model.size}`)
    }
  }
}
