if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface TypeFieldAssign_Params {
	counter?: number;
}
class Ticker {
	count: number = 0;
	bump(): number {
		this.count += 1;
		return 's';
	}
}
class TypeFieldAssign extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__counter = new ObservedPropertySimplePU(0, this, 'counter');
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: TypeFieldAssign_Params) {
		if (params.counter !== undefined) {
			this.counter = params.counter;
		}
	}
	updateStateVars(params: TypeFieldAssign_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__counter.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__counter.aboutToBeDeleted();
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
	update() {
		this.counter = 's';
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Text.create(`${this.counter}`);
		}, Text);
		Text.pop();
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'TypeFieldAssign';
	}
}
registerNamedRoute(() => new TypeFieldAssign(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
