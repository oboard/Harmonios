// Exercise the production pager reset and reclamation wait without guest assets.
#include "data_pager.h"

int main() {
    // An empty path cannot resolve a config file. Exercise real default
    // logging with mixed string/integer fields on the native host.
    HmDataPager::LoadExperimentConfig("");
    HmDataPager pager;
    pager.Reset();
    pager.Reset();
    // No mapped pages: Fault must refuse the address, but linking this real
    // method also ensures the split statistics helpers are present.
    return pager.Fault(0) ? 1 : 0;
}
