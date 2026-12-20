cmake_minimum_required(VERSION 3.16)
project(fcitx5-linuxime VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(Fcitx5Core REQUIRED)
include("${FCITX_INSTALL_CMAKECONFIG_DIR}/Fcitx5Utils/Fcitx5CompilerSettings.cmake" OPTIONAL)

add_library(linuxime MODULE src/linuxime.cpp)
set_target_properties(linuxime PROPERTIES PREFIX "")
target_link_libraries(linuxime Fcitx5::Core)

install(TARGETS linuxime DESTINATION "${FCITX_INSTALL_ADDONDIR}")
install(FILES src/linuxime-addon.conf DESTINATION "${FCITX_INSTALL_PKGDATADIR}/addon" RENAME linuxime.conf)
install(FILES src/linuxime.conf DESTINATION "${FCITX_INSTALL_PKGDATADIR}/inputmethod")
