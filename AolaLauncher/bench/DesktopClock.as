// 桌面端高刷计时回归样本。用 tools/asc/asc.jar 的 Main 编译，
// 参数为 -AS3 -import <playerglobal_import.abc> -swf DesktopClock,320,200,25 DesktopClock.as
// 以 1 倍速分别运行 30 和 144 FPS，检查 avm_trace 中的 CLOCK_STEP 250。
// 从左到右记录逻辑帧、getTimer 毫秒、1 秒回调数、10 毫秒回调数、舞台帧率。
// 正常负载下第 250 帧约为 10 秒。阻塞时短间隔回调可能被合并，不能当作时钟。
// 仅单独运行此样本，约 18.5 秒后会退出测试播放器。
package {
    import flash.display.MovieClip;
    import flash.display.Sprite;
    import flash.events.Event;
    import flash.utils.getTimer;
    import flash.utils.setInterval;
    import flash.system.fscommand;

    public class DesktopClock extends MovieClip {
        private var marker:Sprite = new Sprite();
        private var frames:int = 0;
        private var seconds:int = 0;
        private var fast:int = 0;
        private var start:int;
        public function DesktopClock() {
            marker.graphics.beginFill(0x13a690);
            marker.graphics.drawRect(0,0,25,25);
            marker.graphics.endFill();
            marker.y = 80;
            addChild(marker);
            start = getTimer();
            trace("CLOCK_START " + start + " " + stage.frameRate);
            addEventListener(Event.ENTER_FRAME, step);
            setInterval(countFast, 10);
            setInterval(countSecond, 1000);
        }
        private function countFast():void { fast++; }
        private function countSecond():void { seconds++; }
        private function step(e:Event):void {
            frames++;
            marker.x = 10 + Math.abs((frames % 140) - 70) * 4;
            if (frames % 25 == 0) {
                trace("CLOCK_STEP " + frames + " " + (getTimer()-start) + " " + seconds + " " + fast + " " + stage.frameRate);
            }
            if (getTimer()-start >= 18500) {
                trace("CLOCK_END " + frames + " " + (getTimer()-start) + " " + seconds + " " + fast + " " + stage.frameRate);
                fscommand("quit");
            }
        }
    }
}
