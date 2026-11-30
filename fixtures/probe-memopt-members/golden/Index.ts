if (!("finalizeConstruction" in ViewPU.prototype)) {
    Reflect.set(ViewPU.prototype, "finalizeConstruction", () => { });
}
interface MemberCard_Params {
    count?: number;
    label?: string;
    shared?: number;
    plain?: number;
}
interface Index_Params {
    shared?: number;
}
class Index extends ViewPU {
    constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
        super(parent, __localStorage, elmtId, extraInfo);
        if (typeof paramsLambda === "function") {
            this.paramsGenerator_ = paramsLambda;
        }
        this.__shared = new ObservedPropertySimplePU(1, this, "shared");
        this.setInitiallyProvidedValue(params);
        this.finalizeConstruction();
    }
    setInitiallyProvidedValue(params: Index_Params) {
        if (params.shared !== undefined) {
            this.shared = params.shared;
        }
    }
    updateStateVars(params: Index_Params) {
    }
    purgeVariableDependenciesOnElmtId(rmElmtId) {
        this.__shared.purgeDependencyOnElmtId(rmElmtId);
    }
    aboutToBeDeleted() {
        this.__shared.aboutToBeDeleted();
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
                    let componentCall = recycleNode ? recycleNode : new MemberCard(this, { label: 'a', shared: this.__shared }, undefined, elmtId, () => { }, { page: "entry/src/main/ets/pages/Index.ets", line: 9, col: 7 });
                    let paramsLambda = () => {
                        return {
                            label: 'a',
                            shared: this.__shared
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
                                recycleNode.aboutToReuse({ label: 'a', shared: this.shared });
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
                        label: 'a'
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
        this.plain = 3;
        if (super["__setReusableMemOptStrategy__Internal"] && typeof super["__setReusableMemOptStrategy__Internal"] === "function") {
            super["__setReusableMemOptStrategy__Internal"](ReusableMemOptStrategy.DEFAULT);
        }
        this.setInitiallyProvidedValue(params);
        this.finalizeConstruction();
    }
    setInitiallyProvidedValue(params: MemberCard_Params) {
        if (params.count !== undefined) {
            this.count = params.count;
        }
        if (params.label === undefined) {
            this.__label.set('x');
        }
        if (params.plain !== undefined) {
            this.plain = params.plain;
        }
    }
    updateStateVars(params: MemberCard_Params) {
        this.__label.reset(params.label);
    }
    purgeVariableDependenciesOnElmtId(rmElmtId) {
        this.__count.purgeDependencyOnElmtId(rmElmtId);
        this.__label.purgeDependencyOnElmtId(rmElmtId);
        this.__shared.purgeDependencyOnElmtId(rmElmtId);
    }
    aboutToBeDeleted() {
        this.__count.aboutToBeDeleted();
        this.__label.aboutToBeDeleted();
        this.__shared.aboutToBeDeleted();
        SubscriberManager.Get().delete(this.id__());
        this.aboutToBeDeletedInternal();
    }
    updateRecycleElmtId(oldElmtId, newElmtId) {
        this.__count.updateElmtId(oldElmtId, newElmtId);
        this.__label.updateElmtId(oldElmtId, newElmtId);
        this.__shared.updateElmtId(oldElmtId, newElmtId);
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
    private plain: number;
    aboutToAppear(): void {
        this.count = 0;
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
        this.__shared.resetSource(params.shared);
    }
}
registerNamedRoute(() => new Index(undefined, {}), "", { bundleName: "com.example.demo", moduleName: "entry", pagePath: "pages/Index", pageFullPath: "entry/src/main/ets/pages/Index", integratedHsp: "false", moduleType: "followWithHap" });
