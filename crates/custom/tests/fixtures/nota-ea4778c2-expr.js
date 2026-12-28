export default device({
    process(l, r) {
        const right = r * 0.25;
        return [l, right];
    }
});
