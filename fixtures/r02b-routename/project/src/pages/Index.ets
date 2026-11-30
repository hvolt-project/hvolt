// Probe: ROUTENAME_NODE ("routeNameNode") — named route via the @Entry argument object.
@Entry({ routeName: 'home' })
@Component
struct RouteNameProbe {
  build() {
    Column() {
      Text('route')
    }
  }
}
