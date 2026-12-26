// Windows file-type icons. No archive paths or contents are passed to the shell.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX

#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#endif

#ifndef WINVER
#define WINVER 0x0A00
#endif

#include <windows.h>
#include <shellapi.h>
#include <shlobj.h>
#include <shlwapi.h>
#include <wincodec.h>
#include <objidl.h>
#include <cwchar>
#include <string>
#include <vector>
#include <cstdint>
#include <cstring>
#include <cstdlib>

template<class T> struct Com { T* p = nullptr; ~Com(){ if(p) p->Release(); } T** out(){return &p;} T* operator->() const{return p;} };
struct Icon { HICON h = nullptr; ~Icon(){if(h) DestroyIcon(h);} };
struct Apartment { HRESULT hr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED); ~Apartment(){if(SUCCEEDED(hr)) CoUninitialize();} };
static bool valid_ext(const std::wstring& s) {
    if(s.empty() || s.size()>24) return false;
    for(wchar_t c:s) if(!((c>=L'a'&&c<=L'z')||(c>=L'0'&&c<=L'9'))) return false;
    return true;
}
static bool local_resource(const std::wstring& p) {
    // Never read UNC, device, relative, mapped-network, or reparse-point paths.
    if(p.size()<4 || p.size()>32760 || !((p[0]>=L'A'&&p[0]<=L'Z')||(p[0]>=L'a'&&p[0]<=L'z')) || p[1]!=L':' || p[2]!=L'\\' || p.find(L':',2)!=std::wstring::npos || p.find(L'/')!=std::wstring::npos) return false;
    std::wstring root=p.substr(0,3);
    if(GetDriveTypeW(root.c_str())!=DRIVE_FIXED) return false;
    size_t pos=3;
    while(pos<p.size()) {
        size_t end=p.find(L'\\',pos); if(end==std::wstring::npos) end=p.size();
        auto part=p.substr(pos,end-pos);
        if(part.empty()||part==L"."||part==L".."||part.back()==L'.'||part.back()==L' ') return false;
        DWORD attr=GetFileAttributesW(p.substr(0,end).c_str());
        if(attr==INVALID_FILE_ATTRIBUTES || (attr&FILE_ATTRIBUTE_REPARSE_POINT)) return false;
        if(end==p.size() && (attr&FILE_ATTRIBUTE_DIRECTORY)) return false;
        pos=end+1;
    }
    auto dot=p.find_last_of(L'.'); if(dot==std::wstring::npos) return false;
    std::wstring ext=p.substr(dot); for(auto& c:ext) if(c>=L'A'&&c<=L'Z') c+=32;
    return ext==L".ico"||ext==L".dll"||ext==L".exe"||ext==L".icl"||ext==L".cpl";
}
static HICON associated_icon(const std::wstring& ext, bool large) {
    if(!valid_ext(ext)) return nullptr;
    std::wstring assoc=L"."+ext;
    DWORD n=0;
    AssocQueryStringW(static_cast<ASSOCF>(0), ASSOCSTR_DEFAULTICON, assoc.c_str(), nullptr, nullptr, &n);
    if(n==0||n>32768) return nullptr;
    std::vector<wchar_t> buf(n);
    if(FAILED(AssocQueryStringW(static_cast<ASSOCF>(0), ASSOCSTR_DEFAULTICON, assoc.c_str(), nullptr, buf.data(), &n))) return nullptr;
    std::wstring value(buf.data());
    if(value.empty()||value[0]==L'@') return nullptr; // indirect resource strings are not resolved
    int index=0;
    size_t comma=value.find_last_of(L',');
    if(comma!=std::wstring::npos) {
        const wchar_t* start=value.c_str()+comma+1; wchar_t* end=nullptr;
        long parsed=wcstol(start,&end,10);
        if(end==start||*end||parsed < -2147483647L || parsed > 2147483647L) return nullptr;
        index=static_cast<int>(parsed); value.resize(comma);
    }
    while(!value.empty()&&value.back()==L' ') value.pop_back();
    if(value.size()>=2&&value.front()==L'"'&&value.back()==L'"') value=value.substr(1,value.size()-2);
    DWORD len=ExpandEnvironmentStringsW(value.c_str(),nullptr,0);
    if(!len||len>32768) return nullptr;
    std::vector<wchar_t> expanded(len);
    DWORD got=ExpandEnvironmentStringsW(value.c_str(),expanded.data(),len);
    if(!got||got>len||!local_resource(expanded.data())) return nullptr;
    HICON icon=nullptr;
    if(FAILED(SHDefExtractIconW(expanded.data(),index,0,&icon,nullptr,MAKELONG(large?64:20,0)))) {if(icon) DestroyIcon(icon); return nullptr;}
    return icon;
}
static SHSTOCKICONID stock_id(const std::wstring& ext) {
    if(ext==L"@folder") return SIID_FOLDER;
    if(ext==L"jpg"||ext==L"jpeg"||ext==L"png"||ext==L"gif"||ext==L"webp"||ext==L"bmp"||ext==L"tiff"||ext==L"heic") return SIID_IMAGEFILES;
    if(ext==L"mp3"||ext==L"wav"||ext==L"flac"||ext==L"aac"||ext==L"ogg"||ext==L"m4a") return SIID_AUDIOFILES;
    if(ext==L"mp4"||ext==L"mkv"||ext==L"avi"||ext==L"mov"||ext==L"webm") return SIID_VIDEOFILES;
    if(ext==L"exe"||ext==L"msi"||ext==L"com") return SIID_APPLICATION;
    return SIID_DOCNOASSOC;
}
extern "C" size_t konkan_native_icon(const wchar_t* key, int32_t large, uint8_t* output, size_t capacity) {
    if(!key||!output||!capacity) return 0;
    try {
        Apartment apartment;
        if(FAILED(apartment.hr)&&apartment.hr!=RPC_E_CHANGED_MODE) return 0;
        std::wstring ext(key);
        Icon icon;
        if(ext!=L"@folder") icon.h=associated_icon(ext,large!=0);
        if(!icon.h) {
            SHSTOCKICONINFO info{}; info.cbSize=sizeof(info);
            if(FAILED(SHGetStockIconInfo(stock_id(ext),SHGSI_ICON|(large?SHGSI_LARGEICON:SHGSI_SMALLICON),&info))) return 0;
            icon.h=info.hIcon;
        }
        Com<IWICImagingFactory> factory;
        if(FAILED(CoCreateInstance(CLSID_WICImagingFactory,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(factory.out())))) return 0;
        Com<IWICBitmap> bitmap;
        if(FAILED(factory->CreateBitmapFromHICON(icon.h,bitmap.out()))) return 0;
        Com<IStream> stream;
        if(FAILED(CreateStreamOnHGlobal(nullptr,TRUE,stream.out()))) return 0;
        Com<IWICBitmapEncoder> encoder;
        if(FAILED(factory->CreateEncoder(GUID_ContainerFormatPng,nullptr,encoder.out()))||FAILED(encoder->Initialize(stream.p,WICBitmapEncoderNoCache))) return 0;
        Com<IWICBitmapFrameEncode> frame;
        if(FAILED(encoder->CreateNewFrame(frame.out(),nullptr))||FAILED(frame->Initialize(nullptr))) return 0;
        UINT w=0,h=0;
        if(FAILED(bitmap->GetSize(&w,&h))||!w||!h||w>256||h>256||FAILED(frame->SetSize(w,h))) return 0;
        WICPixelFormatGUID fmt=GUID_WICPixelFormat32bppBGRA;
        if(FAILED(frame->SetPixelFormat(&fmt))||FAILED(frame->WriteSource(bitmap.p,nullptr))||FAILED(frame->Commit())||FAILED(encoder->Commit())) return 0;
        STATSTG stat{};
        if(FAILED(stream->Stat(&stat,STATFLAG_NONAME))||stat.cbSize.QuadPart>capacity) return 0;
        LARGE_INTEGER zero{}; if(FAILED(stream->Seek(zero,STREAM_SEEK_SET,nullptr))) return 0;
        ULONG read=0; ULONG bytes=static_cast<ULONG>(stat.cbSize.QuadPart);
        if(FAILED(stream->Read(output,bytes,&read))||read!=bytes) return 0;
        return read;
    } catch(...) { return 0; }
}
