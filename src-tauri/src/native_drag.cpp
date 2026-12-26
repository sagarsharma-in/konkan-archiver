// Windows virtual-file drag source. No network or external runtime dependency.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <ole2.h>
#include <shlobj.h>
#include <shlwapi.h>
#include <cstdint>
#include <cstddef>
#include <cstring>
#include <cwchar>
#include <new>
#include <vector>
#include <string>

struct KonkanDragEntry {
    const wchar_t* name;
    const wchar_t* staged_path;
    uint64_t size;
    int32_t directory;
};
using Prepare = int32_t (*)(void*);

struct PrepareJob { void* context; Prepare prepare; int32_t result; };
static DWORD WINAPI prepare_worker(void* raw) {
    auto* job = static_cast<PrepareJob*>(raw);
    job->result = job->prepare(job->context);
    return 0;
}

// Keep the OLE apartment pumping while the Rust extractor works off-thread.
// The job and context remain alive until the worker has definitely finished.
static bool prepare_with_messages(void* context, Prepare prepare) {
    PrepareJob job{context, prepare, 0};
    HANDLE thread = CreateThread(nullptr, 0, prepare_worker, &job, 0, nullptr);
    if (!thread) return false;
    DWORD index = 0;
    HRESULT hr = CoWaitForMultipleHandles(COWAIT_DISPATCH_CALLS | COWAIT_DISPATCH_WINDOW_MESSAGES,
                                           INFINITE, 1, &thread, &index);
    if (FAILED(hr)) WaitForSingleObject(thread, INFINITE);
    // Even if a COM wait returns unexpectedly, never let the worker outlive job.
    WaitForSingleObject(thread, INFINITE);
    CloseHandle(thread);
    return job.result != 0;
}

class VirtualData final : public IDataObject {
    LONG refs_ = 1;
    CLIPFORMAT descriptors_ = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileGroupDescriptorW"));
    CLIPFORMAT contents_ = static_cast<CLIPFORMAT>(RegisterClipboardFormatW(L"FileContents"));
    std::vector<FILEDESCRIPTORW> descriptors_data_;
    std::vector<std::wstring> paths_;
    void* context_;
    Prepare prepare_;
    bool prepared_ = false;
    bool attempted_ = false;
public:
    VirtualData(const KonkanDragEntry* entries, size_t count, void* context, Prepare prepare)
        : context_(context), prepare_(prepare) {
        descriptors_data_.reserve(count);
        paths_.reserve(count);
        for (size_t i = 0; i < count; ++i) {
            FILEDESCRIPTORW fd{};
            fd.dwFlags = FD_ATTRIBUTES | FD_UNICODE;
            fd.dwFileAttributes = entries[i].directory ? FILE_ATTRIBUTE_DIRECTORY : FILE_ATTRIBUTE_NORMAL;
            if (!entries[i].directory) {
                fd.dwFlags |= FD_FILESIZE;
                fd.nFileSizeHigh = static_cast<DWORD>(entries[i].size >> 32);
                fd.nFileSizeLow = static_cast<DWORD>(entries[i].size);
            }
            const size_t len = wcslen(entries[i].name);
            if (len >= MAX_PATH) throw std::bad_alloc(); // Rust validates before crossing FFI.
            std::memcpy(fd.cFileName, entries[i].name, (len + 1) * sizeof(wchar_t));
            descriptors_data_.push_back(fd);
            paths_.emplace_back(entries[i].staged_path);
        }
    }
    bool valid() const { return descriptors_ && contents_; }
    void detach() { context_ = nullptr; prepare_ = nullptr; }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (iid == IID_IUnknown || iid == IID_IDataObject) { *out = static_cast<IDataObject*>(this); AddRef(); return S_OK; }
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return InterlockedIncrement(&refs_); }
    ULONG STDMETHODCALLTYPE Release() override { const LONG n = InterlockedDecrement(&refs_); if (!n) delete this; return n; }
    HRESULT STDMETHODCALLTYPE QueryGetData(FORMATETC* f) override {
        if (!f) return E_POINTER;
        if (f->dwAspect != DVASPECT_CONTENT) return DV_E_DVASPECT;
        if (f->cfFormat == descriptors_) {
            if (!(f->tymed & TYMED_HGLOBAL)) return DV_E_TYMED;
            return f->lindex == -1 ? S_OK : DV_E_LINDEX;
        }
        if (f->cfFormat == contents_) {
            if (!(f->tymed & TYMED_ISTREAM)) return DV_E_TYMED;
            if (f->lindex == -1) return S_OK; // format availability probe
            if (f->lindex < 0 || static_cast<size_t>(f->lindex) >= paths_.size()) return DV_E_LINDEX;
            if (descriptors_data_[f->lindex].dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) return DV_E_LINDEX;
            return S_OK;
        }
        return DV_E_FORMATETC;
    }
    HRESULT STDMETHODCALLTYPE GetData(FORMATETC* f, STGMEDIUM* m) override {
        if (!m) return E_POINTER;
        *m = STGMEDIUM{};
        HRESULT hr = QueryGetData(f);
        if (FAILED(hr)) return hr;
        if (f->cfFormat == descriptors_) {
            const size_t bytes = offsetof(FILEGROUPDESCRIPTORW, fgd) + descriptors_data_.size() * sizeof(FILEDESCRIPTORW);
            HGLOBAL mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes);
            if (!mem) return E_OUTOFMEMORY;
            auto* group = static_cast<FILEGROUPDESCRIPTORW*>(GlobalLock(mem));
            if (!group) { GlobalFree(mem); return E_OUTOFMEMORY; }
            group->cItems = static_cast<UINT>(descriptors_data_.size());
            std::memcpy(group->fgd, descriptors_data_.data(), descriptors_data_.size() * sizeof(FILEDESCRIPTORW));
            GlobalUnlock(mem);
            m->tymed = TYMED_HGLOBAL;
            m->hGlobal = mem;
            return S_OK;
        }
        if (f->lindex < 0) return DV_E_LINDEX;
        // Metadata queries do not extract anything. Stage once, on the first content request.
        if (!prepared_) {
            if (attempted_ || !context_ || !prepare_) return STG_E_READFAULT;
            attempted_ = true;
            prepared_ = prepare_with_messages(context_, prepare_);
            if (!prepared_) return STG_E_READFAULT;
        }
        IStream* stream = nullptr;
        hr = SHCreateStreamOnFileEx(paths_[f->lindex].c_str(), STGM_READ | STGM_SHARE_DENY_NONE,
                                    FILE_ATTRIBUTE_NORMAL, FALSE, nullptr, &stream);
        if (FAILED(hr)) return hr;
        m->tymed = TYMED_ISTREAM;
        m->pstm = stream;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetDataHere(FORMATETC*, STGMEDIUM*) override { return DV_E_FORMATETC; }
    HRESULT STDMETHODCALLTYPE GetCanonicalFormatEtc(FORMATETC*, FORMATETC* out) override {
        if (!out) return E_POINTER; out->ptd = nullptr; return DATA_S_SAMEFORMATETC;
    }
    HRESULT STDMETHODCALLTYPE SetData(FORMATETC*, STGMEDIUM*, BOOL) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE EnumFormatEtc(DWORD direction, IEnumFORMATETC** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (direction != DATADIR_GET) return E_NOTIMPL;
        FORMATETC formats[] = {
            {descriptors_, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL},
            {contents_, nullptr, DVASPECT_CONTENT, -1, TYMED_ISTREAM},
        };
        return SHCreateStdEnumFmtEtc(2, formats, out);
    }
    HRESULT STDMETHODCALLTYPE DAdvise(FORMATETC*, DWORD, IAdviseSink*, DWORD*) override { return OLE_E_ADVISENOTSUPPORTED; }
    HRESULT STDMETHODCALLTYPE DUnadvise(DWORD) override { return OLE_E_ADVISENOTSUPPORTED; }
    HRESULT STDMETHODCALLTYPE EnumDAdvise(IEnumSTATDATA**) override { return OLE_E_ADVISENOTSUPPORTED; }
};

class CopySource final : public IDropSource {
    LONG refs_ = 1;
public:
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (iid == IID_IUnknown || iid == IID_IDropSource) { *out = static_cast<IDropSource*>(this); AddRef(); return S_OK; }
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return InterlockedIncrement(&refs_); }
    ULONG STDMETHODCALLTYPE Release() override { const LONG n = InterlockedDecrement(&refs_); if (!n) delete this; return n; }
    HRESULT STDMETHODCALLTYPE QueryContinueDrag(BOOL escape, DWORD keys) override {
        if (escape || (keys & MK_RBUTTON)) return DRAGDROP_S_CANCEL;
        if (!(keys & MK_LBUTTON)) return DRAGDROP_S_DROP;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GiveFeedback(DWORD) override { return DRAGDROP_S_USEDEFAULTCURSORS; }
};

// Return 1 for accepted copy, 0 for cancelled/no target, negative for errors.
extern "C" int32_t konkan_virtual_drag(const KonkanDragEntry* entries, size_t count,
                                        void* context, Prepare prepare) noexcept {
    if (!entries || !count || !context || !prepare) return -1;
    if (!(GetAsyncKeyState(VK_LBUTTON) & 0x8000)) return 0;
    HRESULT init = OleInitialize(nullptr);
    if (FAILED(init)) return -2;
    VirtualData* data = nullptr;
    CopySource* source = nullptr;
    int32_t result = -3;
    try {
        data = new VirtualData(entries, count, context, prepare);
        source = new CopySource();
        if (data->valid()) {
            ReleaseCapture();
            DWORD effect = DROPEFFECT_NONE;
            const HRESULT hr = DoDragDrop(data, source, DROPEFFECT_COPY, &effect);
            if (hr == DRAGDROP_S_DROP && (effect & DROPEFFECT_COPY)) result = 1;
            else if (hr == DRAGDROP_S_CANCEL || SUCCEEDED(hr)) result = 0;
            else result = -4;
        }
    } catch (...) { result = -3; }
    if (data) { data->detach(); data->Release(); }
    if (source) source->Release();
    OleUninitialize();
    return result;
}
