if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface UiWatchName_Params {
	counter?: number;
	total?: number;
}
class UiWatchName extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__counter = new ObservedPropertySimplePU(0, this, 'counter');
		this.__total = new ObservedPropertySimplePU(0, this, 'total');
		this.setInitiallyProvidedValue(params);
		this.declareWatch('counter', this.onMissing);
		this.declareWatch('total', this.onPresent);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: UiWatchName_Params) {
		if (params.counter !== undefined) {
			this.counter = params.counter;
		}
		if (params.total !== undefined) {
			this.total = params.total;
		}
	}
	updateStateVars(params: UiWatchName_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__counter.purgeDependencyOnElmtId(rmElmtId);
		this.__total.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__counter.aboutToBeDeleted();
		this.__total.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	private __counter: ObservedPropertySimplePU<number>;
	get counter() {
		return this.__counter.get();
	}
	set counter(newValue: number) {
		this.__counter.set(newValue);
	}
	private __total: ObservedPropertySimplePU<number>;
	get total() {
		return this.__total.get();
	}
	set total(newValue: number) {
		this.__total.set(newValue);
	}
	onPresent() {
		this.total += 1;
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Text.create(`${this.counter}${this.total}`);
		}, Text);
		Text.pop();
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'UiWatchName';
	}
}
registerNamedRoute(() => new UiWatchName(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
