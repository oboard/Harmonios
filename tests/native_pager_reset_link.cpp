// Exercise the production pager reset and reclamation wait without guest assets.
#include "data_pager.h"

int main() {
    HmDataPager pager;
    pager.Reset();
    pager.Reset();
    return 0;
}
