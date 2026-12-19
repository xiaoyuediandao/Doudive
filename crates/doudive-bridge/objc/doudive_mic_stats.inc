// One mic at a time. The device callback never performs I/O or HAL queries.
// The optional counter reader runs on a blocking worker, once per second.
static atomic_bool micDiagnostic;
static atomic_uint micCallbacks, micInputFrames, micDrops, micErrors, previousDevice;
static atomic_int micDriver, micRate, micChannels, micSinkStatus, micQueueStatus;

static void micCount(atomic_uint *counter, UInt32 n) {
    if (atomic_load_explicit(&micDiagnostic,memory_order_relaxed))
        atomic_fetch_add_explicit(counter,n,memory_order_relaxed);
}
static void micFrames(UInt32 frames) {
    if (!atomic_load_explicit(&micDiagnostic,memory_order_relaxed)) return;
    atomic_fetch_add_explicit(&micCallbacks,1,memory_order_relaxed);
    atomic_fetch_add_explicit(&micInputFrames,frames,memory_order_relaxed);
}
void doudive_mic_stats_enable(bool enable) {
    if (enable) {
        micCallbacks=micInputFrames=micDrops=micErrors=previousDevice=0;
    }
    micDiagnostic=enable;
}
static BOOL micProperty(AudioObjectID obj, AudioObjectPropertySelector key,
                        AudioObjectPropertyScope scope,void *value,UInt32 size) {
    AudioObjectPropertyAddress address={key,scope,kAudioObjectPropertyElementMain};
    UInt32 n=size;
    return obj && AudioObjectHasProperty(obj,&address) &&
        AudioObjectGetPropertyData(obj,&address,0,NULL,&n,value)==noErr && size==n;
}
void doudive_mic_stats(DDMicStats *out) {
    if (!out || !micDiagnostic) return;
    AudioDeviceID device=0;
    UInt32 transport=0, alive=0, muted=0;
    Float64 rate=0;
    Float32 gain=0;
    AudioObjectPropertyScope global=kAudioObjectPropertyScopeGlobal;
    AudioObjectPropertyScope input=kAudioDevicePropertyScopeInput;
    micProperty(kAudioObjectSystemObject,kAudioHardwarePropertyDefaultInputDevice,global,&device,sizeof(device));
    micProperty(device,kAudioDevicePropertyTransportType,global,&transport,sizeof(transport));
    micProperty(device,kAudioDevicePropertyNominalSampleRate,global,&rate,sizeof(rate));
    BOOL hasAlive=micProperty(device,kAudioDevicePropertyDeviceIsAlive,global,&alive,sizeof(alive));
    BOOL hasMute=micProperty(device,kAudioDevicePropertyMute,input,&muted,sizeof(muted));
    BOOL hasGain=micProperty(device,kAudioDevicePropertyVolumeScalar,input,&gain,sizeof(gain));
    int kind=device?6:0;
    switch (transport) {
        case kAudioDeviceTransportTypeBuiltIn: kind=1; break;
        case kAudioDeviceTransportTypeBluetooth: case kAudioDeviceTransportTypeBluetoothLE: kind=2; break;
        case kAudioDeviceTransportTypeUSB: kind=3; break;
        case kAudioDeviceTransportTypeVirtual: kind=4; break;
        case kAudioDeviceTransportTypeAggregate: kind=5; break;
    }
    // The transient Core Audio ID never leaves this translation unit.
    UInt32 last=atomic_exchange(&previousDevice,device);
    NSOperatingSystemVersion os=NSProcessInfo.processInfo.operatingSystemVersion;
    *out=(DDMicStats){
        .driver=micDriver,.sink_rate=micRate,.sink_channels=micChannels,
        .sink_status=micSinkStatus,.queue_status=micQueueStatus,
        .device_kind=kind,.device_rate=(int)rate,.device_alive=hasAlive?!!alive:-1,
        .device_mute=hasMute?!!muted:-1,.device_gain=hasGain?(int)lroundf(100*gain):-1,
        .device_changed=last && last!=device,.callbacks=micCallbacks,
        .input_frames=micInputFrames,.dropped=micDrops,.conversion_errors=micErrors,
        .macos_major=(uint32_t)os.majorVersion,.macos_minor=(uint32_t)os.minorVersion,
        .macos_patch=(uint32_t)os.patchVersion
    };
}
