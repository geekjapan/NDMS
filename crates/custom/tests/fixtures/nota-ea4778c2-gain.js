export default device({
    params: { gain: percent(50) },
    process(l, r) {
        return [l * gain, r * gain];
    }
});
