if (!("finalizeConstruction" in ViewPU.prototype)) {
    Reflect.set(ViewPU.prototype, "finalizeConstruction", () => { });
}
interface SharedStorageProbe_Params {
    v?: number;
}
class SharedStorageProbe extends ViewPU {
    constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
        super(parent, __localStorage, elmtId, extraInfo);
        if (typeof paramsLambda === "function") {
            this.paramsGenerator_ = paramsLambda;
        }
        this.__v = this.createStorageLink('k', 0, "v");
        this.setInitiallyProvidedValue(params);
        this.finalizeConstruction();
    }
    setInitiallyProvidedValue(params: SharedStorageProbe_Params) {
    }
    updateStateVars(params: SharedStorageProbe_Params) {
    }
    purgeVariableDependenciesOnElmtId(rmElmtId) {
        this.__v.purgeDependencyOnElmtId(rmElmtId);
    }
    aboutToBeDeleted() {
        this.__v.aboutToBeDeleted();
        SubscriberManager.Get().delete(this.id__());
        this.aboutToBeDeletedInternal();
    }
    private __v: ObservedPropertyAbstractPU<number>;
    get v() {
        return this.__v.get();
    }
    set v(newValue: number) {
        this.__v.set(newValue);
    }
    initialRender() {
        this.observeComponentCreation2((elmtId, isInitialRender) => {
            Column.create();
        }, Column);
        this.observeComponentCreation2((elmtId, isInitialRender) => {
            Text.create(`${this.v}`);
        }, Text);
        Text.pop();
        Column.pop();
    }
    rerender() {
        this.updateDirtyElements();
    }
    static getEntryName(): string {
        return "SharedStorageProbe";
    }
}
{
    registerNamedRoute(() => new SharedStorageProbe(undefined, {}, true ? LocalStorage.getShared() : undefined), "", { bundleName: "com.example.demo", moduleName: "entry", pagePath: "pages/Index", pageFullPath: "entry/src/main/ets/pages/Index", integratedHsp: "false", moduleType: "followWithHap" });
}
