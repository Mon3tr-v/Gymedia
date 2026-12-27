fn main() {
    // 构建参数变化时需要重新编译以刷新内置版本信息
    for key in ["GYMEDIA_GIT_SHA", "GYMEDIA_BUILD_TIME"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
}
