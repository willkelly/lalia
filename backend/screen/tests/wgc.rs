//! No picker or desktop. The Windows check supplies a WARP texture itself.
#[test]
fn the_first_picture_chooses_and_the_cpu_matches_pipewire() {
    moq_video::frame::check_conversion();
}

#[cfg(all(windows, feature = "capture"))]
#[test]
fn warp_reads_the_picture_without_a_video_processor() {
    moq_video::frame::d3d11::check_warp();
}
