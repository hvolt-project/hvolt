if (!("finalizeConstruction" in ViewPU.prototype)) {
    Reflect.set(ViewPU.prototype, "finalizeConstruction", () => { });
}
interface MemberCard_Params {
    count?: number;
    label?: string;
    shared?: number;
    linkModel?: Model;
    consumed?: string;
    storage?: number;
    local?: number;
    watched?: number;
    plain?: number;
}
interface Index_Params {
    shared?: number;
    model?: Model;
    consumed?: string;
}
// Probe: which members contribute a statement to the V1 `resetStateVarsOnReuse` body at
// compatible 26 (`createResetStateVarsOnReuseForV1`).
@Observed
class Model {
    v: number = 0;
}
class Index extends ViewPU {
    constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
        super(parent, __localStorage, elmtId, extraInfo);
        if (typeof paramsLambda === "function") {
            this.paramsGenerator_ = paramsLambda;
        }
        this.__shared = new ObservedPropertySimplePU(1, this, "shared");
        this.__model = new ObservedPropertyObjectPU(new Model(), this, "model");
        this.__consumed = new ObservedPropertySimplePU('p', this, "consumed");
        this.addProvidedVar("consumed", this.__consumed, false);
        this.setInitiallyProvidedValue(params);
        this.finalizeConstruction();
    }
    setInitiallyProvidedValue(params: Index_Params) {
        if (params.shared !== undefined) {
            this.shared = params.shared;
        }
        if (params.model !== undefined) {
            this.model = params.model;
        }
        if (params.consumed !== undefined) {
            this.consumed = params.consumed;
        }
    }
    updateStateVars(params: Index_Params) {
    }
    purgeVariableDependenciesOnElmtId(rmElmtId) {
        this.__shared.purgeDependencyOnElmtId(rmElmtId);
        this.__model.purgeDependencyOnElmtId(rmElmtId);
        this.__consumed.purgeDependencyOnElmtId(rmElmtId);
    }
    aboutToBeDeleted() {
        this.__shared.aboutToBeDeleted();
        this.__model.aboutToBeDeleted();
        this.__consumed.aboutToBeDeleted();
        SubscriberManager.Get().delete(this.id__());
        this.aboutToBeDeletedInternal();
    }
    private __shared: ObservedPropertySimplePU<number>;
    get shared() {
        return this.__shared.get();
    }
    set shared(newValue: number) {
        this.__shared.set(newValue);
    }
    private __model: ObservedPropertyObjectPU<Model>;
    get model() {
        return this.__model.get();
    }
    set model(newValue: Model) {
        this.__model.set(newValue);
    }
    private __consumed: ObservedPropertySimplePU<string>;
    get consumed() {
        return this.__consumed.get();
    }
    set consumed(newValue: string) {
        this.__consumed.set(newValue);
    }
    initialRender() {
        this.observeComponentCreation2((elmtId, isInitialRender) => {
            Column.create();
        }, Column);
        this.observeComponentCreation2((elmtId, isInitialRender) => {
            __Recycle__.create();
        }, __Recycle__);
        {
            Reusable(MemberCard);
            this.observeRecycleComponentCreation("MemberCard", (elmtId, isInitialRender, recycleNode = null, isPreRender = false) => {
                ViewStackProcessor.StartGetAccessRecordingFor(elmtId);
                if (isInitialRender) {
                    let componentCall = recycleNode ? recycleNode : new MemberCard(this, { label: 'a', shared: this.__shared, linkModel: this.model }, undefined, elmtId, () => { }, { page: "entry/src/main/ets/pages/Index.ets", line: 16, col: 7 });
                    let paramsLambda = () => {
                        return {
                            label: 'a',
                            shared: this.__shared,
                            linkModel: this.model
                        };
                    };
                    componentCall.paramsGenerator_ = paramsLambda;
                    let recycFlag = isPreRender ? recycleNode == null : recycleNode !== null;
                    ViewPU.createRecycle(componentCall, recycFlag, "MemberCard", () => {
                        if (this.___pushRecycleElmtIdToRenderStack && typeof this.___pushRecycleElmtIdToRenderStack === "function") {
                            this.___pushRecycleElmtIdToRenderStack(recycleNode?.id__());
                        }
                        if (recycleNode && typeof recycleNode.aboutToReuseInternal === "function") {
                            recycleNode.aboutToReuseInternal();
                        }
                        else {
                            if (recycleNode.aboutToReuse && typeof recycleNode.aboutToReuse === "function") {
                                recycleNode.aboutToReuse({ label: 'a', shared: this.shared, linkModel: this.model });
                            }
                            recycleNode.rerender();
                        }
                        if (this.___popRecycleElmtIdToRenderStack && typeof this.___popRecycleElmtIdToRenderStack === "function") {
                            this.___popRecycleElmtIdToRenderStack();
                        }
                    });
                }
                else {
                    this.updateStateVarsOfChildByElmtId(elmtId, {
                        label: 'a', linkModel: this.model
                    });
                }
                ViewStackProcessor.StopGetAccessRecording();
            }, MemberCard);
        }
        __Recycle__.pop();
        Column.pop();
    }
    rerender() {
        this.updateDirtyElements();
    }
    public resetStateVarsOnReuse(params: Object): void {
    }
    static getEntryName(): string {
        return "Index";
    }
}
class MemberCard extends ViewPU {
    constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
        super(parent, __localStorage, elmtId, extraInfo);
        if (typeof paramsLambda === "function") {
            this.paramsGenerator_ = paramsLambda;
        }
        this.__count = new ObservedPropertySimplePU(0, this, "count");
        this.__label = new SynchedPropertySimpleOneWayPU(params.label, this, "label");
        this.__shared = new SynchedPropertySimpleTwoWayPU(params.shared, this, "shared");
        this.__linkModel = new SynchedPropertyNesedObjectPU(params.linkModel, this, "linkModel");
        this.__consumed = this.initializeConsume("consumed", "consumed");
        this.__storage = this.createStorageLink('storageKey', 0, "storage");
        this.__watched = new ObservedPropertySimplePU(1, this, "watched");
        this.plain = 3;
        if (super["__setReusableMemOptStrategy__Internal"] && typeof super["__setReusableMemOptStrategy__Internal"] === "function") {
            super["__setReusableMemOptStrategy__Internal"](ReusableMemOptStrategy.DEFAULT);
        }
        this.setInitiallyProvidedValue(params);
        this.declareWatch("watched", this.onCount);
        this.finalizeConstruction();
    }
    setInitiallyProvidedValue(params: MemberCard_Params) {
        if (params.count !== undefined) {
            this.count = params.count;
        }
        if (params.label === undefined) {
            this.__label.set('x');
        }
        this.__linkModel.set(params.linkModel);
        if (params.watched !== undefined) {
            this.watched = params.watched;
        }
        if (params.plain !== undefined) {
            this.plain = params.plain;
        }
    }
    updateStateVars(params: MemberCard_Params) {
        this.__label.reset(params.label);
        this.__linkModel.set(params.linkModel);
    }
    purgeVariableDependenciesOnElmtId(rmElmtId) {
        this.__count.purgeDependencyOnElmtId(rmElmtId);
        this.__label.purgeDependencyOnElmtId(rmElmtId);
        this.__shared.purgeDependencyOnElmtId(rmElmtId);
        this.__linkModel.purgeDependencyOnElmtId(rmElmtId);
        this.__consumed.purgeDependencyOnElmtId(rmElmtId);
        this.__storage.purgeDependencyOnElmtId(rmElmtId);
        this.__local.purgeDependencyOnElmtId(rmElmtId);
        this.__watched.purgeDependencyOnElmtId(rmElmtId);
    }
    aboutToBeDeleted() {
        this.__count.aboutToBeDeleted();
        this.__label.aboutToBeDeleted();
        this.__shared.aboutToBeDeleted();
        this.__linkModel.aboutToBeDeleted();
        this.__consumed.aboutToBeDeleted();
        this.__storage.aboutToBeDeleted();
        this.__local.aboutToBeDeleted();
        this.__watched.aboutToBeDeleted();
        SubscriberManager.Get().delete(this.id__());
        this.aboutToBeDeletedInternal();
    }
    updateRecycleElmtId(oldElmtId, newElmtId) {
        this.__count.updateElmtId(oldElmtId, newElmtId);
        this.__label.updateElmtId(oldElmtId, newElmtId);
        this.__shared.updateElmtId(oldElmtId, newElmtId);
        this.__linkModel.updateElmtId(oldElmtId, newElmtId);
        this.__consumed.updateElmtId(oldElmtId, newElmtId);
        this.__storage.updateElmtId(oldElmtId, newElmtId);
        this.__local.updateElmtId(oldElmtId, newElmtId);
        this.__watched.updateElmtId(oldElmtId, newElmtId);
    }
    private __count: ObservedPropertySimplePU<number>;
    get count() {
        return this.__count.get();
    }
    set count(newValue: number) {
        this.__count.set(newValue);
    }
    private __label: SynchedPropertySimpleOneWayPU<string>;
    get label() {
        return this.__label.get();
    }
    set label(newValue: string) {
        this.__label.set(newValue);
    }
    private __shared: SynchedPropertySimpleTwoWayPU<number>;
    get shared() {
        return this.__shared.get();
    }
    set shared(newValue: number) {
        this.__shared.set(newValue);
    }
    private __linkModel: SynchedPropertyNesedObjectPU<Model>;
    get linkModel() {
        return this.__linkModel.get();
    }
    private __consumed: ObservedPropertyAbstractPU<string>;
    get consumed() {
        return this.__consumed.get();
    }
    set consumed(newValue: string) {
        this.__consumed.set(newValue);
    }
    private __storage: ObservedPropertyAbstractPU<number>;
    get storage() {
        return this.__storage.get();
    }
    set storage(newValue: number) {
        this.__storage.set(newValue);
    }
    private __local: ObservedPropertyAbstractPU<number> = this.createLocalStorageLink<number>('localKey', 0, "local");
    get local() {
        return this.__local.get();
    }
    set local(newValue: number) {
        this.__local.set(newValue);
    }
    private __watched: ObservedPropertySimplePU<number>;
    get watched() {
        return this.__watched.get();
    }
    set watched(newValue: number) {
        this.__watched.set(newValue);
    }
    private plain: number;
    onCount(): void {
    }
    initialRender() {
        this.observeComponentCreation2((elmtId, isInitialRender) => {
            Text.create(this.label);
        }, Text);
        Text.pop();
    }
    rerender() {
        this.updateDirtyElements();
    }
    public resetStateVarsOnReuse(params: Object): void {
        this.reInitializeConsume("consumed", "consumed");
        this.__shared.resetSource(params.shared);
    }
}
registerNamedRoute(() => new Index(undefined, {}), "", { bundleName: "com.example.demo", moduleName: "entry", pagePath: "pages/Index", pageFullPath: "entry/src/main/ets/pages/Index", integratedHsp: "false", moduleType: "followWithHap" });
