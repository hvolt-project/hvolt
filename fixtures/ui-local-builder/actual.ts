if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
if (PUV2ViewBase.contextStack === undefined) {
	Reflect.set(PUV2ViewBase, 'contextStack', []);
}
interface UiLocalBuilder_Params {}
function localContent(parent = null) {
	(parent ? parent : this).observeComponentCreation2((elmtId, isInitialRender) => {
		Column.create();
	}, Column);
	(parent ? parent : this).observeComponentCreation2((elmtId, isInitialRender) => {
		Text.create('x');
	}, Text);
	Text.pop();
	Column.pop();
}
class UiLocalBuilder extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: UiLocalBuilder_Params) {}
	updateStateVars(params: UiLocalBuilder_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {}
	aboutToBeDeleted() {
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	initialRender() {
		PUV2ViewBase.contextStack && PUV2ViewBase.contextStack.push(this);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		localContent.bind(this)();
		Column.pop();
		PUV2ViewBase.contextStack && PUV2ViewBase.contextStack.pop();
	}
	rerender() {
		PUV2ViewBase.contextStack && PUV2ViewBase.contextStack.push(this);
		this.updateDirtyElements();
		PUV2ViewBase.contextStack && PUV2ViewBase.contextStack.pop();
	}
	static getEntryName(): string {
		return 'UiLocalBuilder';
	}
}
registerNamedRoute(() => new UiLocalBuilder(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
