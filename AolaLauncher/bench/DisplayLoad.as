// 桌面呈现对照。用 asc 编译，参数与 DesktopClock.as 相同，
// 将 -swf 后的参数换成 DisplayLoad,960,560,50 DisplayLoad.as。
// 50 FPS 逻辑，4 组位图，450 个矢量对象，其中 150 个每逻辑帧位移。
// 以 AOLA_BENCH_OUTPUT 指定各轮 JSON，固定窗口大小和 1 倍速。
// 通过 --graphics dx12 和 --graphics vulkan 对照。约 18.5 秒自动退出。
package {
    import flash.display.Bitmap;
    import flash.display.BitmapData;
    import flash.display.MovieClip;
    import flash.display.Sprite;
    import flash.events.Event;
    import flash.system.fscommand;
    import flash.utils.getTimer;

    public class DisplayLoad extends MovieClip {
        private var pages:Array = [];
        private var views:Array = [];
        private var frame:int = 0;
        private var start:int;
        private var icons:Array = [];

        public function DisplayLoad() {
            for (var i:int = 0; i < 32; i++) {
                var image:BitmapData = new BitmapData(768, 768, false, 0x234563 + i * 0x50303);
                pages.push(image);
                if (i < 8) {
                    var bitmap:Bitmap = new Bitmap(image);
                    bitmap.width = bitmap.height = 232;
                    bitmap.x = 240 * (i % 4);
                    bitmap.y = 280 * int(i / 4);
                    views.push(bitmap);
                    addChild(bitmap);
                }
            }
            for (var j:int=0; j<450; j++) {
                var icon:Sprite = new Sprite();
                icon.graphics.beginFill(0x90C000 + j*5873,0.67);
                icon.graphics.drawRoundRect(0,0,29,24,8,8);
                icon.graphics.endFill();
                icon.x = j%30*32;
                icon.y = int(j/30)*37;
                icons.push(icon);
                addChild(icon);
            }
            start = getTimer();
            trace("TEXTURE_START " + start);
            addEventListener(Event.ENTER_FRAME, step);
        }

        private function step(e:Event):void {
            frame++;
            if (frame % 50 == 0) {
                var page:int = int(frame / 50) % 4;
                for (var i:int = 0; i < 8; i++) {
                    views[i].bitmapData = pages[page * 8 + i];
                }
                trace("TEXTURE_SWAP " + frame + " " + (getTimer() - start));
            }
            for (var j:int=0; j<150; j++) {
                icons[j].x = j%30*32 + Math.abs((frame+j)%24-12);
            }
            views[0].x = Math.abs(frame % 16 - 8);
            if (getTimer() - start >= 18500) {
                trace("TEXTURE_END " + frame + " " + (getTimer() - start));
                fscommand("quit");
            }
        }
    }
}
