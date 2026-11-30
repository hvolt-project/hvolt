if (!('finalizeConstruction' in ViewPU.prototype)) {
	Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {});
}
interface Batch7Probe_Params {
	text?: string;
}
interface NoBuild_Params {
	value?: string;
}
class NoBuild extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__value = new ObservedPropertySimplePU('', this, 'value');
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: NoBuild_Params) {
		if (params.value !== undefined) {
			this.value = params.value;
		}
	}
	updateStateVars(params: NoBuild_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__value.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__value.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	private __value: ObservedPropertySimplePU<string>;
	get value() {
		return this.__value.get();
	}
	set value(newValue: string) {
		this.__value.set(newValue);
	}
	render() {
		Column(() => {
			Text(this.value);
		});
	}
	initialRender() {}
	rerender() {
		this.updateDirtyElements();
	}
}
class Batch7Probe extends ViewPU {
	constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
		super(parent, __localStorage, elmtId, extraInfo);
		if (typeof paramsLambda === 'function') {
			this.paramsGenerator_ = paramsLambda;
		}
		this.__text = new ObservedPropertySimplePU('', this, 'text');
		this.setInitiallyProvidedValue(params);
		this.finalizeConstruction();
	}
	setInitiallyProvidedValue(params: Batch7Probe_Params) {
		if (params.text !== undefined) {
			this.text = params.text;
		}
	}
	updateStateVars(params: Batch7Probe_Params) {}
	purgeVariableDependenciesOnElmtId(rmElmtId) {
		this.__text.purgeDependencyOnElmtId(rmElmtId);
	}
	aboutToBeDeleted() {
		this.__text.aboutToBeDeleted();
		SubscriberManager.Get().delete(this.id__());
		this.aboutToBeDeletedInternal();
	}
	private __text: ObservedPropertySimplePU<string>;
	get text() {
		return this.__text.get();
	}
	set text(newValue: string) {
		this.__text.set(newValue);
	}
	initialRender() {
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			Column.create();
		}, Column);
		this.observeComponentCreation2((elmtId, isInitialRender) => {
			TextInput.create({ text: {
				value: this.text,
				changeEvent: (newValue) => {
					this.text = newValue;
				}
			} });
			TextInput.fontSize(12);
		}, TextInput);
		{
			this.observeComponentCreation2((elmtId, isInitialRender) => {
				if (isInitialRender) {
					let componentCall = new NoBuild(this, {}, undefined, elmtId, () => {}, {
						page: 'entry/src/main/ets/pages/Index.ets',
						line: 21,
						col: 7
					});
					ViewPU.create(componentCall);
					let paramsLambda = () => {
						return {};
					};
					componentCall.paramsGenerator_ = paramsLambda;
				} else {
					this.updateStateVarsOfChildByElmtId(elmtId, {});
				}
			}, { name: 'NoBuild' });
		}
		Column.pop();
	}
	rerender() {
		this.updateDirtyElements();
	}
	static getEntryName(): string {
		return 'Batch7Probe';
	}
}
registerNamedRoute(() => new Batch7Probe(undefined, {}), '', {
	bundleName: 'com.example.demo',
	moduleName: 'entry',
	pagePath: 'pages/Index',
	pageFullPath: 'entry/src/main/ets/pages/Index',
	integratedHsp: 'false',
	moduleType: 'followWithHap'
});
