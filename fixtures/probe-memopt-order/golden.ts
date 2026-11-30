if (!("finalizeConstruction" in ViewPU.prototype)) {
    Reflect.set(ViewPU.prototype, "finalizeConstruction", () => { });
}
interface MemberCard_Params {
    linkOne?: number;
    pOne?: string;
    linkTwo?: number;
    pTwo?: string;
}
interface Index_Params {
    a?: number;
    b?: number;
    pOne?: string;
    pTwo?: string;
}
class Index extends ViewPU {
    constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo) {
        super(parent, __localStorage, elmtId, extraInfo);
        if (typeof paramsLambda === "function") {
            this.paramsGenerator_ = paramsLambda;
        }
        this.__a = new ObservedPropertySimplePU(1, this, "a");
        this.__b = new ObservedPropertySimplePU(2, this, "b");
        this.__pOne = new ObservedPropertySimplePU('p1', this, "pOne");
        this.addProvidedVar("pOne", this.__pOne, false);
        this.__pTwo = new ObservedPropertySimplePU('p2', this, "pTwo");
        this.addProvidedVar("pTwo", this.__pTwo, false);
        this.setInitiallyProvidedValue(params);
        this.finalizeConstruction();
    }
    setInitiallyProvidedValue(params: Index_Params) {
        if (params.a !== undefined) {
            this.a = params.a;
        }
        if (params.b !== undefined) {
            this.b = params.b;
        }
        if (params.pOne !== undefined) {
            this.pOne = params.pOne;
        }
        if (params.pTwo !== undefined) {
            this.pTwo = params.pTwo;
        }
    }
    updateStateVars(params: Index_Params) {
    }
    purgeVariableDependenciesOnElmtId(rmElmtId) {
        this.__a.purgeDependencyOnElmtId(rmElmtId);
        this.__b.purgeDependencyOnElmtId(rmElmtId);
        this.__pOne.purgeDependencyOnElmtId(rmElmtId);
        this.__pTwo.purgeDependencyOnElmtId(rmElmtId);
    }
    aboutToBeDeleted() {
        this.__a.aboutToBeDeleted();
        this.__b.aboutToBeDeleted();
        this.__pOne.aboutToBeDeleted();
        this.__pTwo.aboutToBeDeleted();
        SubscriberManager.Get().delete(this.id__());
        this.aboutToBeDeletedInternal();
    }
    private __a: ObservedPropertySimplePU<number>;
    get a() {
        return this.__a.get();
    }
    set a(newValue: number) {
        this.__a.set(newValue);
    }
    private __b: ObservedPropertySimplePU<number>;
    get b() {
        return this.__b.get();
    }
    set b(newValue: number) {
        this.__b.set(newValue);
    }
    private __pOne: ObservedPropertySimplePU<string>;
    get pOne() {
        return this.__pOne.get();
    }
    set pOne(newValue: string) {
        this.__pOne.set(newValue);
    }
    private __pTwo: ObservedPropertySimplePU<string>;
    get pTwo() {
        return this.__pTwo.get();
    }
    set pTwo(newValue: string) {
        this.__pTwo.set(newValue);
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
                    let componentCall = recycleNode ? recycleNode : new MemberCard(this, { linkOne: this.__a, linkTwo: this.__b }, undefined, elmtId, () => { }, { page: "entry/src/main/ets/pages/Index.ets", line: 12, col: 7 });
                    let paramsLambda = () => {
                        return {
                            linkOne: this.__a,
                            linkTwo: this.__b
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
                                recycleNode.aboutToReuse({ linkOne: this.a, linkTwo: this.b });
                            }
                            recycleNode.rerender();
                        }
                        if (this.___popRecycleElmtIdToRenderStack && typeof this.___popRecycleElmtIdToRenderStack === "function") {
                            this.___popRecycleElmtIdToRenderStack();
                        }
                    });
                }
                else {
                    this.updateStateVarsOfChildByElmtId(elmtId, {});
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
        this.__linkOne = new SynchedPropertySimpleTwoWayPU(params.linkOne, this, "linkOne");
        this.__pOne = this.initializeConsume("pOne", "pOne");
        this.__linkTwo = new SynchedPropertySimpleTwoWayPU(params.linkTwo, this, "linkTwo");
        this.__pTwo = this.initializeConsume("pTwo", "pTwo");
        if (super["__setReusableMemOptStrategy__Internal"] && typeof super["__setReusableMemOptStrategy__Internal"] === "function") {
            super["__setReusableMemOptStrategy__Internal"](ReusableMemOptStrategy.DEFAULT);
        }
        this.setInitiallyProvidedValue(params);
        this.finalizeConstruction();
    }
    setInitiallyProvidedValue(params: MemberCard_Params) {
    }
    updateStateVars(params: MemberCard_Params) {
    }
    purgeVariableDependenciesOnElmtId(rmElmtId) {
        this.__linkOne.purgeDependencyOnElmtId(rmElmtId);
        this.__pOne.purgeDependencyOnElmtId(rmElmtId);
        this.__linkTwo.purgeDependencyOnElmtId(rmElmtId);
        this.__pTwo.purgeDependencyOnElmtId(rmElmtId);
    }
    aboutToBeDeleted() {
        this.__linkOne.aboutToBeDeleted();
        this.__pOne.aboutToBeDeleted();
        this.__linkTwo.aboutToBeDeleted();
        this.__pTwo.aboutToBeDeleted();
        SubscriberManager.Get().delete(this.id__());
        this.aboutToBeDeletedInternal();
    }
    updateRecycleElmtId(oldElmtId, newElmtId) {
        this.__linkOne.updateElmtId(oldElmtId, newElmtId);
        this.__pOne.updateElmtId(oldElmtId, newElmtId);
        this.__linkTwo.updateElmtId(oldElmtId, newElmtId);
        this.__pTwo.updateElmtId(oldElmtId, newElmtId);
    }
    private __linkOne: SynchedPropertySimpleTwoWayPU<number>;
    get linkOne() {
        return this.__linkOne.get();
    }
    set linkOne(newValue: number) {
        this.__linkOne.set(newValue);
    }
    private __pOne: ObservedPropertyAbstractPU<string>;
    get pOne() {
        return this.__pOne.get();
    }
    set pOne(newValue: string) {
        this.__pOne.set(newValue);
    }
    private __linkTwo: SynchedPropertySimpleTwoWayPU<number>;
    get linkTwo() {
        return this.__linkTwo.get();
    }
    set linkTwo(newValue: number) {
        this.__linkTwo.set(newValue);
    }
    private __pTwo: ObservedPropertyAbstractPU<string>;
    get pTwo() {
        return this.__pTwo.get();
    }
    set pTwo(newValue: string) {
        this.__pTwo.set(newValue);
    }
    initialRender() {
        this.observeComponentCreation2((elmtId, isInitialRender) => {
            Text.create('x');
        }, Text);
        Text.pop();
    }
    rerender() {
        this.updateDirtyElements();
    }
    public resetStateVarsOnReuse(params: Object): void {
        this.reInitializeConsume("pOne", "pOne");
        this.reInitializeConsume("pTwo", "pTwo");
        this.__linkOne.resetSource(params.linkOne);
        this.__linkTwo.resetSource(params.linkTwo);
    }
}
registerNamedRoute(() => new Index(undefined, {}), "", { bundleName: "com.example.demo", moduleName: "entry", pagePath: "pages/Index", pageFullPath: "entry/src/main/ets/pages/Index", integratedHsp: "false", moduleType: "followWithHap" });
