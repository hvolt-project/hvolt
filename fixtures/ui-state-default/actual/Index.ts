if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface UiStateDefault_Params {
	optional?: number;
	counted?: number;
}
class UiStateDefault extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__optional = new ObservedPropertySimplePU(undefined, this, 'optional');
		this.__counted = new ObservedPropertySimplePU(1, this, 'counted');
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: UiStateDefault_Params) {
		if (params.optional !== undefined) {
			this.optional = params.optional;
		}
		if (params.counted !== undefined) {
			this.counted = params.counted;
		}
	}
	updateStateVars(params: UiStateDefault_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__optional.purgeDependencyOnElmtId(rmElmtId);
		this.__counted.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__optional.aboutToBeDeleted();
		this.__counted.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	private __optional?: ObservedPropertySimplePU<number>;
	get optional() {
		return this.__optional.get();
	}
	set optional(newValue: number) {
		this.__optional.set(newValue);
	}
	private __counted: ObservedPropertySimplePU<number>;
	get counted() {
		return this.__counted.get();
	}
	set counted(newValue: number) {
		this.__counted.set(newValue);
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Text.create(`${this.optional}${this.counted}`);
		}, Text);
		Text.pop();
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'UiStateDefault';
	}
}
registerNamedRoute(() => new UiStateDefault(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
