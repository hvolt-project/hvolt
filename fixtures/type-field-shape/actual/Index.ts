if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface FieldShapeProbe_Params {
	holder?: Holder;
}
interface Holder {
	count: number;
}
class FieldShapeProbe extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__holder = new ObservedPropertyObjectPU({}, this, 'holder');
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: FieldShapeProbe_Params) {
		if (params.holder !== undefined) {
			this.holder = params.holder;
		}
	}
	updateStateVars(params: FieldShapeProbe_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__holder.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__holder.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	private __holder: ObservedPropertyObjectPU<Holder>;
	get holder() {
		return this.__holder.get();
	}
	set holder(newValue: Holder) {
		this.__holder.set(newValue);
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Text.create(`${this.holder.count}`);
		}, Text);
		Text.pop();
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'FieldShapeProbe';
	}
}
registerNamedRoute(() => new FieldShapeProbe(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
