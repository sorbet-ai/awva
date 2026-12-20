// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// The master effects' instance (engines.h Effect): its regions on the heap, zero-filled.
#include <cstring>
#include <new>

#include "awva_sdk/engines.h"

namespace awva::sdk {

namespace {
void* region(size_t bytes) {
	void* p = ::operator new(bytes, std::align_val_t(AWVA_FX_ALIGN));
	std::memset(p, 0, bytes);
	return p;
}
void release(void* p) { ::operator delete(p, std::align_val_t(AWVA_FX_ALIGN)); }
} // namespace

Effect::Effect() :
    hot_(region(AWVA_FX_HOT_BYTES)), stream_(region(AWVA_FX_STREAM_BYTES)), bulk_(region(AWVA_FX_BULK_BYTES)) {}

Effect::~Effect() {
	release(hot_);
	release(stream_);
	release(bulk_);
}

int Effect::find_param(std::string_view name) {
	for (int i = 0; i < num_params(); i++)
		if (name == param_desc(i).name) return i;
	return -1;
}

} // namespace awva::sdk
