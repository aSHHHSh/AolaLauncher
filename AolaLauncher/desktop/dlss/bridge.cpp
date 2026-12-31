// Local, optional x64 D3D12 bridge for Streamline 2.14.16. Only one rendering
// thread may own this API and submit to the queue while evaluating a frame.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <Windows.h>
#include <bcrypt.h>
#include <wintrust.h>
#include <softpub.h>
#include <d3d12.h>
#include <wrl/client.h>
#include <algorithm>
#include <array>
#include <cassert>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>
#include <sl.h>
#include <sl_dlss.h>

using Microsoft::WRL::ComPtr;
using Clock=std::chrono::steady_clock;
using u32=uint32_t;
using u64=uint64_t;
namespace {
constexpr auto FEATURE=sl::kFeatureDLSS;
constexpr auto SRC=D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
constexpr auto HOST=D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
constexpr auto DST=D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
constexpr auto DIRECT=D3D12_COMMAND_LIST_TYPE_DIRECT;
struct SignedLibrary {const wchar_t *name;const char *sha;};
// These pins match the NVIDIA-signed Windows x64 release. Review and replace
// them together with the headers when deliberately updating the local SDK.
constexpr SignedLibrary manifest[]={
    {L"nvngx_dlss.dll","D00B5B0AB29C3CA101B70C3A5ECB3A01B7EF33766A3383A28A18623083E6123E"},
    {L"sl.common.dll","38EEA3B4209AFC455636EA372B5933D65FCC13BECEC6C84D101DCFC4D8648F75"},
    {L"sl.dlss.dll","18871EEA87C90345DA97D8109FAA81EA7D5840E8D99B51B55B0E46CFA177F84E"},
    {L"sl.interposer.dll","B1D7395AEBD7B9722841D64DCF7433680020B6A8E421F851C16D5BA0C2182EDF"},
    {L"sl.pcl.dll","5698C38E722318681F215C9FE68E45B9BEDD51378ACC699D8EEE26E961E57770"}
};
struct VerifiedFile {
    HANDLE file=INVALID_HANDLE_VALUE;
    ~VerifiedFile(){if(file!=INVALID_HANDLE_VALUE)CloseHandle(file);}
    bool verify(const std::wstring& path,const char* pin) {
        auto attrs=GetFileAttributesW(path.c_str());
        if(attrs==INVALID_FILE_ATTRIBUTES || (attrs&FILE_ATTRIBUTE_REPARSE_POINT))return false;
        file=CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ,nullptr,OPEN_EXISTING,FILE_FLAG_SEQUENTIAL_SCAN,nullptr);
        if(file==INVALID_HANDLE_VALUE)return false;
        BCRYPT_ALG_HANDLE alg=nullptr; BCRYPT_HASH_HANDLE hash=nullptr;
        if(BCryptOpenAlgorithmProvider(&alg,BCRYPT_SHA256_ALGORITHM,nullptr,0)<0)return false;
        bool ok=BCryptCreateHash(alg,&hash,nullptr,0,nullptr,0,0)>=0;
        BYTE buffer[32768],digest[32];DWORD read=0;
        while(ok){
            if(!ReadFile(file,buffer,sizeof(buffer),&read,nullptr)){ok=false;break;}
            if(!read)break;
            ok=BCryptHashData(hash,buffer,read,0)>=0;
        }
        if(ok)ok=BCryptFinishHash(hash,digest,sizeof(digest),0)>=0;
        if(hash)BCryptDestroyHash(hash);
        BCryptCloseAlgorithmProvider(alg,0);
        if(!ok)return false;
        char hex[65]{};
        for(size_t i=0;i<32;i++)std::snprintf(hex+2*i,3,"%02X",unsigned(digest[i]));
        if(std::strcmp(hex,pin)!=0)return false;
        WINTRUST_FILE_INFO object{};object.cbStruct=sizeof(object);object.pcwszFilePath=path.c_str();
        WINTRUST_DATA trust{};trust.cbStruct=sizeof(trust);trust.dwUIChoice=WTD_UI_NONE;
        trust.dwUnionChoice=WTD_CHOICE_FILE;trust.pFile=&object;trust.dwStateAction=WTD_STATEACTION_VERIFY;
        trust.dwProvFlags=WTD_CACHE_ONLY_URL_RETRIEVAL;
        GUID policy=WINTRUST_ACTION_GENERIC_VERIFY_V2;
        LONG result=WinVerifyTrust(nullptr,&policy,&trust);
        trust.dwStateAction=WTD_STATEACTION_CLOSE;
        WinVerifyTrust(nullptr,&policy,&trust);
        return result==ERROR_SUCCESS;
    }
};
struct Slot {
    ComPtr<ID3D12CommandAllocator> pool;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Resource> keep[4];
    u64 submitted=0;
};
#define CHECK_SL(expr) do { auto res=(expr); if(res!=sl::Result::eOk)return 1000+int(res); }while(false)
#define CHECK_DX(expr) do { HRESULT hr=(expr); if(FAILED(hr))return int(hr); }while(false)
#define DECL(name) PFun_##name *name=nullptr
#define RESOLVE(name) name=reinterpret_cast<PFun_##name*>(GetProcAddress(loader,#name)); if(!name)return 5
struct Bridge {
    VerifiedFile locks[std::size(manifest)];
    HMODULE loader=nullptr;
    std::wstring dir;
    const wchar_t *search=nullptr;
    sl::ViewportHandle view{1u};
    DECL(slInit);DECL(slShutdown);DECL(slIsFeatureSupported);DECL(slIsFeatureLoaded);DECL(slSetD3DDevice);
    DECL(slGetFeatureFunction);DECL(slGetNewFrameToken);DECL(slSetConstants);DECL(slSetTagForFrame);
    DECL(slEvaluateFeature);DECL(slFreeResources);
    DECL(slDLSSGetOptimalSettings);DECL(slDLSSSetOptions);
    bool initialized=false,active=false,configured=false,parentError=false;
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12Fence> fence;
    std::array<Slot,6> slots;
    u64 serial=0;
    u32 frame=0,iw=0,ih=0,ow=0,oh=0;
    Clock::time_point last{};
    int init(const wchar_t *directory) {
        if(!directory || wcslen(directory)<4 || directory[1]!=L':' || directory[2]!=L'\\')return 1;
        dir=directory;
        while(dir.back()==L'\\')dir.pop_back();
        WIN32_FIND_DATAW entry{};
        HANDLE scan=FindFirstFileW((dir+L"\\*.dll").c_str(),&entry);
        if(scan==INVALID_HANDLE_VALUE)return 2;
        bool allowed=true;
        do {
            bool known=_wcsicmp(entry.cFileName,L"ash10_dlss.dll")==0;
            for(auto& lib:manifest)known|=_wcsicmp(entry.cFileName,lib.name)==0;
            if(!known){allowed=false;break;}
        } while(FindNextFileW(scan,&entry));
        FindClose(scan);
        if(!allowed)return 2;
        for(size_t i=0;i<std::size(manifest);++i){
            auto path=dir+L"\\"+manifest[i].name;
            if(!locks[i].verify(path,manifest[i].sha))return 30+int(i);
            if(auto h=GetModuleHandleW(manifest[i].name)) {
                wchar_t actual[1024]{};
                if(!GetModuleFileNameW(h,actual,1024)||_wcsicmp(actual,path.c_str()))return 3;
            }
        }
        loader=LoadLibraryExW((dir+L"\\sl.interposer.dll").c_str(),nullptr,LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_SYSTEM32);
        if(!loader)return 4;
        RESOLVE(slInit);RESOLVE(slShutdown);RESOLVE(slIsFeatureSupported);RESOLVE(slIsFeatureLoaded);RESOLVE(slSetD3DDevice);
        RESOLVE(slGetFeatureFunction);RESOLVE(slGetNewFrameToken);RESOLVE(slSetConstants);RESOLVE(slSetTagForFrame);
        RESOLVE(slEvaluateFeature);RESOLVE(slFreeResources);
        search=dir.c_str();
        sl::Preferences p{};
        p.flags=sl::PreferenceFlags::eUseManualHooking|sl::PreferenceFlags::eDisableCLStateTracking|sl::PreferenceFlags::eUseFrameBasedResourceTagging;
        p.renderAPI=sl::RenderAPI::eD3D12;p.engine=sl::EngineType::eCustom;p.engineVersion="10.0.0";
        p.projectId="190dbc1f-a956-457a-a7f5-3097bd080c60";
        p.pathsToPlugins=&search;p.numPathsToPlugins=1;p.featuresToLoad=&FEATURE;p.numFeaturesToLoad=1;
        p.showConsole=false;p.pathToLogsAndData=nullptr;p.logLevel=sl::LogLevel::eOff;
        CHECK_SL(slInit(p,sl::kSDKVersion));
        initialized=true;return 0;
    }
    int attach(ID3D12Device* d,ID3D12CommandQueue* q,u64 wanted) {
        if(!initialized || !d || !q || device || q->GetDesc().Type!=DIRECT)return 6;
        ComPtr<ID3D12Device> parent;
        CHECK_DX(q->GetDevice(IID_PPV_ARGS(&parent)));
        if(parent.Get()!=d)return 7;
        LUID id=d->GetAdapterLuid();
        if(wanted && wanted!=((u64(u32(id.HighPart))<<32)|id.LowPart))return 8;
        sl::AdapterInfo info{};
        info.deviceLUID=(uint8_t*)&id;info.deviceLUIDSizeInBytes=sizeof(id);
        CHECK_SL(slIsFeatureSupported(FEATURE,info));
        device=d; queue=q;
        CHECK_SL(slSetD3DDevice(d));
        bool loaded=false;CHECK_SL(slIsFeatureLoaded(FEATURE,loaded));if(!loaded)return 9;
        void *optimal=nullptr,*options=nullptr;
        CHECK_SL(slGetFeatureFunction(FEATURE,"slDLSSGetOptimalSettings",optimal));
        CHECK_SL(slGetFeatureFunction(FEATURE,"slDLSSSetOptions",options));
        slDLSSGetOptimalSettings=reinterpret_cast<PFun_slDLSSGetOptimalSettings*>(optimal);
        slDLSSSetOptions=reinterpret_cast<PFun_slDLSSSetOptions*>(options);
        if(!optimal||!options)return 10;
        CHECK_DX(device->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&fence)));
        return 0;
    }
    int drain(){
        if(!serial || !fence)return 0;
        if(fence->GetCompletedValue()==UINT64_MAX)return 11;
        if(fence->GetCompletedValue()<serial) {
            HANDLE event=CreateEventW(nullptr,FALSE,FALSE,nullptr);
            if(!event)return 12;
            bool done=SUCCEEDED(fence->SetEventOnCompletion(serial,event))&&WaitForSingleObject(event,5000)==WAIT_OBJECT_0;
            CloseHandle(event);
            if(!done)return 12;
        }
        for(auto& s:slots)for(auto& r:s.keep)r.Reset();
        return 0;
    }
    int release() {
        int e=drain(); if(e)return e;
        if(active){CHECK_SL(slFreeResources(FEATURE,view));active=false;}
        configured=false;
        return 0;
    }
    int size(u32 width,u32 height,u32 *x,u32 *y) {
        if(!fence||!width||!height||width>16384||height>16384||!x||!y)return 13;
        if(width!=ow||height!=oh||!configured) {
            sl::DLSSOptions opt{};opt.mode=sl::DLSSMode::eMaxQuality;
            opt.outputWidth=width;opt.outputHeight=height;
            opt.colorBuffersHDR=sl::eFalse;opt.useAutoExposure=sl::eTrue;
            sl::DLSSOptimalSettings sizes{};
            CHECK_SL(slDLSSGetOptimalSettings(opt,sizes));
            if(!sizes.optimalRenderWidth||!sizes.optimalRenderHeight||sizes.optimalRenderWidth>=width||sizes.optimalRenderHeight>=height)return 14;
            int e=release();if(e)return e;
            CHECK_SL(slDLSSSetOptions(view,opt));
            iw=sizes.optimalRenderWidth;ih=sizes.optimalRenderHeight;ow=width;oh=height;configured=true;
        }
        *x=iw;*y=ih;return 0;
    }
    sl::Constants constants(float x,float y,bool reset) const {
        sl::Constants c{};
        auto unit=[](){
            sl::float4x4 m;
            m[0]={1,0,0,0};m[1]={0,1,0,0};m[2]={0,0,1,0};m[3]={0,0,0,1};
            return m;
        };
        c.clipToPrevClip=c.prevClipToClip=c.clipToLensClip=unit();
        c.cameraViewToClip=unit(); c.clipToCameraView=unit();
        c.cameraViewToClip[0].x=2.f/iw; c.cameraViewToClip[1].y=2.f/ih;
        c.clipToCameraView[0].x=iw/2.f; c.clipToCameraView[1].y=ih/2.f;
        c.cameraPos={0,0,0}; c.cameraUp={0,1,0}; c.cameraRight={1,0,0}; c.cameraFwd={0,0,1};
        c.cameraNear=0.f;c.cameraFar=1.f;c.cameraFOV=0.f;c.cameraAspectRatio=float(iw)/ih;
        c.cameraPinholeOffset={0,0};
        c.jitterOffset={x,y}; c.mvecScale={1.f/iw,1.f/ih};
        c.depthInverted=sl::eFalse; c.cameraMotionIncluded=sl::eTrue; c.motionVectors3D=sl::eFalse;
        c.motionVectorsJittered=sl::eFalse;c.motionVectorsDilated=sl::eFalse;
        c.reset=reset?sl::eTrue:sl::eFalse; c.orthographicProjection=sl::eTrue;
        return c;
    }

    int evaluate(ID3D12Resource* const r[4],u32 inW,u32 inH,u32 outW,u32 outH,float x,float y,bool reset) {
        if(!configured || parentError || inW!=iw || inH!=ih || outW!=ow || outH!=oh)return 15;
        if(!std::isfinite(x)||!std::isfinite(y)||std::abs(x)>.501f||std::abs(y)>.501f)return 16;
        const DXGI_FORMAT formats[]={DXGI_FORMAT_R8G8B8A8_UNORM,DXGI_FORMAT_R16G16_FLOAT,DXGI_FORMAT_R32_FLOAT,DXGI_FORMAT_R8G8B8A8_UNORM};
        for(int i=0;i<4;i++) {
            if(!r[i])return 17;
            auto d=r[i]->GetDesc();
            if(d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.Width!=(i==3?ow:iw)||d.Height!=(i==3?oh:ih)
                ||d.SampleDesc.Count!=1||d.MipLevels!=1||d.DepthOrArraySize!=1||d.Format!=formats[i])return 18;
            if(i==3?!(d.Flags&D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS):(d.Flags&D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE))return 19;
            ComPtr<ID3D12Device> parent;
            CHECK_DX(r[i]->GetDevice(IID_PPV_ARGS(&parent)));
            if(parent.Get()!=device.Get())return 20;
        }
        // Wait only when releasing resources or resizing, never block the render thread
        // to reuse a busy command allocator. An exhausted ring requests host fallback.
        const u64 done=fence->GetCompletedValue();
        if(done==UINT64_MAX)return 11;
        Slot& slot=slots[serial%slots.size()];
        if(slot.submitted>done)return 21;
        for(auto& s:slots)if(s.submitted && s.submitted<=done) {
            for(auto& resource:s.keep)resource.Reset();
            s.submitted=0;
        }
        if(!slot.pool)CHECK_DX(device->CreateCommandAllocator(DIRECT,IID_PPV_ARGS(&slot.pool)));
        if(!slot.list) {
            CHECK_DX(device->CreateCommandList(0,DIRECT,slot.pool.Get(),nullptr,IID_PPV_ARGS(&slot.list)));
        } else {
            CHECK_DX(slot.pool->Reset());
            CHECK_DX(slot.list->Reset(slot.pool.Get(),nullptr));
        }
        auto cmd=slot.list.Get();
        D3D12_RESOURCE_BARRIER barriers[3]{};
        for(int i=0;i<3;++i){
            barriers[i].Type=D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            barriers[i].Transition={r[i],D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,HOST,SRC};
        }
        cmd->ResourceBarrier(3,barriers);
        for(int i=0;i<4;i++)slot.keep[i]=r[i];
        sl::Extent in{0,0,iw,ih},out{0,0,ow,oh};
        sl::Resource color(sl::ResourceType::eTex2d,r[0],SRC),motion(sl::ResourceType::eTex2d,r[1],SRC);
        sl::Resource depth(sl::ResourceType::eTex2d,r[2],SRC),result(sl::ResourceType::eTex2d,r[3],DST);
        sl::ResourceTag tags[]={
            {&color,sl::kBufferTypeScalingInputColor,sl::eValidUntilEvaluate,&in},
            {&depth,sl::kBufferTypeDepth,sl::eValidUntilEvaluate,&in},
            {&motion,sl::kBufferTypeMotionVectors,sl::eValidUntilEvaluate,&in},
            {&result,sl::kBufferTypeScalingOutputColor,sl::eValidUntilEvaluate,&out}
        };
        const sl::BaseStructure* inputs[]={&view};
        sl::FrameToken* token=nullptr;
        auto now=Clock::now();
        auto c=constants(x,y,reset||!active||now-last>std::chrono::milliseconds(250));
        // Errors before ExecuteCommandLists never change any host resource state.
        parentError=true;
        ++frame;
        CHECK_SL(slGetNewFrameToken(token,&frame));if(!token)return 22;
        CHECK_SL(slSetConstants(c,*token,view));
        CHECK_SL(slSetTagForFrame(*token,view,tags,4,cmd));
        CHECK_SL(slEvaluateFeature(FEATURE,*token,inputs,1,cmd));
        active=true;
        D3D12_RESOURCE_BARRIER uav{};
        uav.Type=D3D12_RESOURCE_BARRIER_TYPE_UAV;uav.UAV.pResource=r[3];
        cmd->ResourceBarrier(1,&uav);
        for(auto& b:barriers)std::swap(b.Transition.StateBefore,b.Transition.StateAfter);
        cmd->ResourceBarrier(3,barriers);
        CHECK_DX(cmd->Close());
        ID3D12CommandList* submit[]={cmd};
        queue->ExecuteCommandLists(1,submit);
        slot.submitted=++serial;
        CHECK_DX(queue->Signal(fence.Get(),serial));
        last=now;parentError=false;
        return 0;
    }
};
Bridge* bridge=nullptr;
int shutdown(){
    if(!bridge)return 0;
    int e=bridge->release();
    // If the device is hung, avoid destroying objects referenced by pending work.
    if(e==12)return e;
    if(bridge->initialized){
        auto r=bridge->slShutdown();
        if(r!=sl::Result::eOk && !e)e=1000+int(r);
    }
    auto loader=bridge->loader;
    delete bridge; bridge=nullptr;
    if(loader)FreeLibrary(loader);
    return e;
}
}
#define API extern "C" __declspec(dllexport) int32_t __cdecl
#define SAFE_CALL(expr) try {return bridge?(expr):23;} catch(...){return 24;}
API ash10_sl_init(const wchar_t* path) noexcept {
    if(bridge)return 25;
    try {
        bridge=new Bridge();
        int e=bridge->init(path);
        if(e)shutdown();
        return e;
    } catch(...){shutdown();return 24;}
}
API ash10_sl_device(void* d,void* q,u64 luid) noexcept {
    SAFE_CALL(bridge->attach((ID3D12Device*)d,(ID3D12CommandQueue*)q,luid))
}
API ash10_sl_size(u32 ow,u32 oh,u32* iw,u32* ih) noexcept {
    SAFE_CALL(bridge->size(ow,oh,iw,ih))
}
API ash10_sl_eval(void* color,void* motion,void* depth,void* output,u32 iw,u32 ih,u32 ow,u32 oh,float jx,float jy,u32 reset) noexcept {
    ID3D12Resource* r[]={(ID3D12Resource*)color,(ID3D12Resource*)motion,(ID3D12Resource*)depth,(ID3D12Resource*)output};
    SAFE_CALL(bridge->evaluate(r,iw,ih,ow,oh,jx,jy,reset!=0))
}
API ash10_sl_release() noexcept {SAFE_CALL(bridge->release())}
API ash10_sl_shutdown() noexcept {try{return shutdown();}catch(...){return 24;}}
