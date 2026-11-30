if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface Batch4Probe_Params {
	count?: number;
	options?: Options;
}
interface Options {
	size: number;
}
class Batch4Probe extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__count = new ObservedPropertySimplePU(0, this, 'count');
		this.__options = new ObservedPropertyObjectPU({ size: 1 }, this, 'options');
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: Batch4Probe_Params) {
		if (params.count !== undefined) {
			this.count = params.count;
		}
		if (params.options !== undefined) {
			this.options = params.options;
		}
	}
	updateStateVars(params: Batch4Probe_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__count.purgeDependencyOnElmtId(rmElmtId);
		this.__options.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__count.aboutToBeDeleted();
		this.__options.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	private __count: ObservedPropertySimplePU<number>;
	get count() {
		return this.__count.get();
	}
	set count(newValue: number) {
		this.__count.set(newValue);
	}
	private __options: ObservedPropertyObjectPU<Options>;
	get options() {
		return this.__options.get();
	}
	set options(newValue: Options) {
		this.__options.set(newValue);
	}
	@Watch('onCount') onCountChanged() {
		this.count = this.count + 1;
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Text.create(`${this.count}`);
			Text.stateStyles({ normal: this.normalStyle });
		}, Text);
		Text.pop();
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'Batch4Probe';
	}
}
registerNamedRoute(() => new Batch4Probe(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
