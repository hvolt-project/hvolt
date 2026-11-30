if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface UiStaticState_Params {
	linked?: number;
}
class UiStaticState extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__linked = new SynchedPropertySimpleTwoWayPU(params.linked, this, 'linked');
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: UiStaticState_Params) {}
	updateStateVars(params: UiStaticState_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__counter.purgeDependencyOnElmtId(rmElmtId);
		this.__linked.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__counter.aboutToBeDeleted();
		this.__linked.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	static counter: number = 0;
	private __linked: SynchedPropertySimpleTwoWayPU<number>;
	get linked() {
		return this.__linked.get();
	}
	set linked(newValue: number) {
		this.__linked.set(newValue);
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Text.create(`${this.counter}${this.linked}`);
		}, Text);
		Text.pop();
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'UiStaticState';
	}
}
registerNamedRoute(() => new UiStaticState(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
