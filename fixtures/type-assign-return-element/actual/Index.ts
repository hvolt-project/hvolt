if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface AssignProbe_Params {
	label?: string;
	numbers?: number[];
}
function needString(): string {
	return 42;
}
class AssignProbe extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__label = new ObservedPropertySimplePU('a', this, 'label');
		this.numbers = [1, 'two'];
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: AssignProbe_Params) {
		if (params.label !== undefined) {
			this.label = params.label;
		}
		if (params.numbers !== undefined) {
			this.numbers = params.numbers;
		}
	}
	updateStateVars(params: AssignProbe_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__label.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__label.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	private __label: ObservedPropertySimplePU<string>;
	get label() {
		return this.__label.get();
	}
	set label(newValue: string) {
		this.__label.set(newValue);
	}
	private numbers: number[];
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Button.createWithLabel('x');
			Button.onClick(() => {
				this.label = 1;
			});
		}, Button);
		Button.pop();
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Text.create(`${needString()}${this.numbers.length}`);
		}, Text);
		Text.pop();
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'AssignProbe';
	}
}
registerNamedRoute(() => new AssignProbe(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
