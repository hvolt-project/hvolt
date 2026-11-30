if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface GlobalBuilderProbe_Params {}
function card(title: string, parent = null) {
	const __title__ = title;
	(parent ? parent : this).observeComponentCreation2((elmtId, isInitialRender, title = __title__) => {
		Column.create();
	}, Column);
	(parent ? parent : this).observeComponentCreation2((elmtId, isInitialRender, title = __title__) => {
		Text.create(title);
	}, Text);
	Text.pop();
	Column.pop();
}
class GlobalBuilderProbe extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: GlobalBuilderProbe_Params) {}
	updateStateVars(params: GlobalBuilderProbe_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {}
	aboutToBeDeleted() {
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		card.bind(this)(1);
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'GlobalBuilderProbe';
	}
}
registerNamedRoute(() => new GlobalBuilderProbe(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
