// Probe: named route via the `@Entry` argument object.
//
// `pre_define.ROUTENAME_NODE` ("routeNameNode") is the identifier the reference emits for the
// `@Entry({ routeName: … })` form: `process_ui_syntax.js::assignRouteNameAndStorage` writes
// `let routeNameNode = …` and `judgeRouteAndStorageForObject` branches on it.
@Entry({ routeName: 'home' })
@Component
struct RouteNameProbe {
  build() {
    Column() {
      Text('route')
    }
  }
}