if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface WatchTargetProbe_Params {
	value?: number;
}
class WatchTargetProbe extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__value = new ObservedPropertySimplePU(0, this, 'value');
		this.setInitiallyProvidedValue(params);
		this.declareWatch('value', this.missingHandler);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: WatchTargetProbe_Params) {
		if (params.value !== undefined) {
			this.value = params.value;
		}
	}
	updateStateVars(params: WatchTargetProbe_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__value.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__value.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	private __value: ObservedPropertySimplePU<number>;
	get value() {
		return this.__value.get();
	}
	set value(newValue: number) {
		this.__value.set(newValue);
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Text.create(`${this.value}`);
		}, Text);
		Text.pop();
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'WatchTargetProbe';
	}
}
registerNamedRoute(() => new WatchTargetProbe(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
