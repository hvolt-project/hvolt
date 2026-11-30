if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface MemberCollision_Params {
	sdkState?: string;
}
class MemberCollision extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__sdkState = new ObservedPropertySimplePU('', this, 'sdkState');
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: MemberCollision_Params) {
		if (params.sdkState !== undefined) {
			this.sdkState = params.sdkState;
		}
	}
	updateStateVars(params: MemberCollision_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__sdkState.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__sdkState.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	private __sdkState: ObservedPropertySimplePU<string>;
	get sdkState() {
		return this.__sdkState.get();
	}
	set sdkState(newValue: string) {
		this.__sdkState.set(newValue);
	}
	private sdkState(): string {
		return 'disk';
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Text.create(this.sdkState());
		}, Text);
		Text.pop();
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'MemberCollision';
	}
}
registerNamedRoute(() => new MemberCollision(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
